package main

import (
	"bytes"
	"crypto/rand"
	"crypto/sha256"
	"encoding/binary"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"strings"

	"google.golang.org/protobuf/proto"

	waBinary "go.mau.fi/whatsmeow/binary"
	"go.mau.fi/whatsmeow/types"
	"go.mau.fi/whatsmeow/util/keys"
)

type M = map[string]any

type Case struct {
	Name string `json:"name"`
	Op   string `json:"op"`
	In   M      `json:"in"`
	Out  M      `json:"out,omitempty"`
	Err  string `json:"err,omitempty"`
}

type Area struct {
	name  string
	cases []Case
	seen  map[string]bool
}

func (a *Area) add(name, op string, in, out M, err error) {
	if a.seen == nil {
		a.seen = map[string]bool{}
	}
	if a.seen[name] {
		panic("duplicate case " + a.name + "/" + name)
	}
	a.seen[name] = true
	c := Case{Name: name, Op: op, In: in, Out: out}
	if err != nil {
		c.Out, c.Err = nil, errText(err)
		if reply, ok := out["reply"]; ok && reply != nil {
			c.Out = M{"reply": reply}
		}
	} else if out == nil {
		panic("case without output: " + a.name + "/" + name)
	}
	a.cases = append(a.cases, c)
}

func (a *Area) wantErr(name string) {
	last := a.cases[len(a.cases)-1]
	if last.Name != name || last.Err == "" {
		panic("expected a failure in " + a.name + "/" + name)
	}
}

func jsonBytes(v any) []byte {
	var buf bytes.Buffer
	enc := json.NewEncoder(&buf)
	enc.SetEscapeHTML(false)
	must(0, enc.Encode(v))
	return bytes.TrimSpace(buf.Bytes())
}

func (a *Area) write(dir string) {
	var buf bytes.Buffer
	fmt.Fprintf(&buf, "{\"area\":%q,\"format\":1,\"cases\":[\n", a.name)
	for i, c := range a.cases {
		buf.Write(jsonBytes(c))
		if i < len(a.cases)-1 {
			buf.WriteByte(',')
		}
		buf.WriteByte('\n')
	}
	buf.WriteString("]}\n")
	if !json.Valid(buf.Bytes()) {
		panic("invalid json in " + a.name)
	}
	tmp := filepath.Join(dir, "."+a.name+".tmp")
	must(0, os.WriteFile(tmp, buf.Bytes(), 0o644))
	must(0, os.Rename(tmp, filepath.Join(dir, a.name+".json")))
	failures, steps := 0, 0
	for _, c := range a.cases {
		if c.Err != "" {
			failures++
		}
		list, _ := c.Out["steps"].([]any)
		for _, step := range list {
			steps++
			if _, bad := step.(M)["err"]; bad {
				failures++
			}
		}
	}
	fmt.Printf("%-14s %4d cases, %4d steps, %3d failures, %d bytes\n", a.name, len(a.cases), steps, failures, buf.Len())
}

// protobuf-go picks a normal or a non-breaking space for its error prefix per build.
func errText(err error) string {
	text := strings.ReplaceAll(err.Error(), "\u00a0", " ")
	if i := strings.IndexFunc(text, func(r rune) bool { return r < ' ' || r > '~' }); i >= 0 {
		text = text[:i]
	}
	return strings.TrimSpace(text)
}

func must[T any](v T, err error) T {
	if err != nil {
		panic(err)
	}
	return v
}

func check(ok bool, msg string) {
	if !ok {
		panic(msg)
	}
}

func hx(b []byte) string { return hex.EncodeToString(b) }

func hxs(list [][]byte) []string {
	out := make([]string, len(list))
	for i, b := range list {
		out[i] = hx(b)
	}
	return out
}

func clone(b []byte) []byte { return append([]byte{}, b...) }

func flip(b []byte, i int) []byte {
	out := clone(b)
	if i < 0 {
		i += len(out)
	}
	out[i] ^= 1
	return out
}

func cat(parts ...[]byte) []byte { return bytes.Join(parts, nil) }

func seed(label string, n int) []byte {
	out := make([]byte, 0, n+32)
	for i := uint32(0); len(out) < n; i++ {
		h := sha256.New()
		h.Write([]byte("parity:" + label))
		_ = binary.Write(h, binary.BigEndian, i)
		out = h.Sum(out)
	}
	return out[:n]
}

func seed32(label string) [32]byte { return [32]byte(seed(label, 32)) }

func keyPair(label string) *keys.KeyPair {
	priv := seed32(label)
	priv[0] &= 248
	priv[31] &= 127
	priv[31] |= 64
	return keys.NewKeyPairFromPrivateKey(priv)
}

type seededReader struct {
	label string
	pos   int
	log   []byte
}

func (r *seededReader) Read(p []byte) (int, error) {
	data := seed(r.label, r.pos+len(p))[r.pos:]
	copy(p, data)
	r.pos += len(p)
	r.log = append(r.log, p...)
	return len(p), nil
}

func withRandom(label string, fn func()) []byte {
	old := rand.Reader
	r := &seededReader{label: "rand:" + label}
	rand.Reader = r
	defer func() { rand.Reader = old }()
	fn()
	return r.log
}

func guard[T any](fn func() (T, error)) (out T, err error) {
	defer func() {
		if p := recover(); p != nil {
			err = fmt.Errorf("go panic: %v", p)
		}
	}()
	return fn()
}

func pb(m proto.Message) []byte {
	return must(proto.MarshalOptions{Deterministic: true}.Marshal(m))
}

func jidJSON(j types.JID) M {
	m := M{"user": j.User, "server": j.Server}
	if j.RawAgent != 0 {
		m["agent"] = j.RawAgent
	}
	if j.Device != 0 {
		m["device"] = j.Device
	}
	if j.Integrator != 0 {
		m["integrator"] = j.Integrator
	}
	return m
}

func valueJSON(v any) M {
	switch t := v.(type) {
	case nil:
		return M{"t": "nil"}
	case string:
		return M{"t": "str", "v": t}
	case types.JID:
		return M{"t": "jid", "v": jidJSON(t)}
	case []byte:
		return M{"t": "bytes", "v": hx(t)}
	case int, int32, int64, uint, uint32, uint64:
		return M{"t": "int", "v": fmt.Sprint(t)}
	case bool:
		return M{"t": "bool", "v": t}
	case []waBinary.Node:
		nodes := make([]any, len(t))
		for i := range t {
			nodes[i] = nodeJSON(t[i])
		}
		return M{"t": "nodes", "v": nodes}
	default:
		panic(fmt.Sprintf("unsupported value %T", v))
	}
}

func nodeJSON(n waBinary.Node) M {
	attrs := make([]any, 0, len(n.Attrs))
	for _, k := range sortedKeys(n.Attrs) {
		attrs = append(attrs, []any{k, valueJSON(n.Attrs[k])})
	}
	return M{"tag": n.Tag, "attrs": attrs, "content": valueJSON(n.Content)}
}
