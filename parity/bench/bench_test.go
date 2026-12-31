package bench

import (
	"bytes"
	"compress/zlib"
	"context"
	"crypto/rand"
	"crypto/sha256"
	"encoding/binary"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"testing"

	_ "github.com/mattn/go-sqlite3"
	"go.mau.fi/libsignal/groups"
	"go.mau.fi/libsignal/logger"
	"go.mau.fi/libsignal/protocol"
	"go.mau.fi/libsignal/session"
	"google.golang.org/protobuf/proto"
	_ "modernc.org/sqlite"

	"go.mau.fi/whatsmeow"
	"go.mau.fi/whatsmeow/appstate"
	waBinary "go.mau.fi/whatsmeow/binary"
	"go.mau.fi/whatsmeow/proto/waAdv"
	"go.mau.fi/whatsmeow/proto/waHistorySync"
	"go.mau.fi/whatsmeow/proto/waServerSync"
	"go.mau.fi/whatsmeow/socket"
	"go.mau.fi/whatsmeow/store"
	"go.mau.fi/whatsmeow/store/sqlstore"
	"go.mau.fi/whatsmeow/types"
	"go.mau.fi/whatsmeow/util/cbcutil"
	"go.mau.fi/whatsmeow/util/gcmutil"
	"go.mau.fi/whatsmeow/util/keys"
	waLog "go.mau.fi/whatsmeow/util/log"
)

var ctx = context.Background()

type quietLog struct{}

func (quietLog) Debug(string, string)   {}
func (quietLog) Info(string, string)    {}
func (quietLog) Warning(string, string) {}
func (quietLog) Error(string, string)   {}
func (quietLog) Configure(string)       {}

func init() {
	var quiet logger.Loggable = quietLog{}
	logger.Setup(&quiet)
}

type manifest struct {
	Frame    struct{ Key string }
	Appstate struct {
		Name         string
		KeyID        string `json:"key_id"`
		KeyData      string `json:"key_data"`
		ExpectedHash string `json:"expected_hash"`
	}
	Media struct {
		MediaKey      string `json:"media_key"`
		Info          whatsmeow.MediaType
		FileSHA256    string `json:"file_sha256"`
		FileEncSHA256 string `json:"file_enc_sha256"`
	}
}

func must[T any](v T, err error) T {
	if err != nil {
		panic(err)
	}
	return v
}

func unhex(s string) []byte { return must(hex.DecodeString(s)) }

func data(name string) []byte { return must(os.ReadFile(filepath.Join("data", name))) }

func loadManifest() (m manifest) {
	must(0, json.Unmarshal(data("manifest.json"), &m))
	return
}

var sizes = []string{"small", "1m"}

func BenchmarkNodeDecode(b *testing.B) {
	for _, size := range sizes {
		raw := data("node_" + size + ".bin")
		b.Run(size, func(b *testing.B) {
			b.SetBytes(int64(len(raw)))
			for b.Loop() {
				must(waBinary.Unmarshal(must(waBinary.Unpack(raw))))
			}
		})
	}
}

func BenchmarkNodeEncode(b *testing.B) {
	for _, size := range sizes {
		raw := data("node_" + size + ".bin")
		node := *must(waBinary.Unmarshal(raw[1:]))
		b.Run(size, func(b *testing.B) {
			b.SetBytes(int64(len(raw)))
			for b.Loop() {
				if len(must(waBinary.Marshal(node))) != len(raw) {
					b.Fatal("length changed")
				}
			}
		})
	}
}

func BenchmarkFrameDecrypt(b *testing.B) {
	aead := must(gcmutil.Prepare(unhex(loadManifest().Frame.Key)))
	for _, size := range sizes {
		raw := data("node_" + size + ".frame.bin")
		b.Run(size, func(b *testing.B) {
			b.SetBytes(int64(len(raw)))
			buf := make([]byte, len(raw))
			for b.Loop() {
				copy(buf, raw)
				must(aead.Open(buf[:0], socket.ParityIV(0), buf, nil))
			}
		})
	}
}

type memStore struct {
	store.NoopStore
	sessions, senderKeys map[string][]byte
	identities           map[string][32]byte
	preKeys              map[uint32]*keys.PreKey
	syncKey              store.AppStateSyncKey
}

func (m *memStore) GetSession(_ context.Context, a string) ([]byte, error) { return m.sessions[a], nil }
func (m *memStore) PutSession(_ context.Context, a string, d []byte) error {
	m.sessions[a] = d
	return nil
}
func (m *memStore) HasSession(_ context.Context, a string) (bool, error) {
	return m.sessions[a] != nil, nil
}
func (m *memStore) PutIdentity(_ context.Context, a string, k [32]byte) error {
	m.identities[a] = k
	return nil
}
func (m *memStore) IsTrustedIdentity(_ context.Context, a string, k [32]byte) (bool, error) {
	old, ok := m.identities[a]
	return !ok || old == k, nil
}
func (m *memStore) GetPreKey(_ context.Context, id uint32) (*keys.PreKey, error) {
	return m.preKeys[id], nil
}
func (m *memStore) RemovePreKey(context.Context, uint32) error { return nil }
func (m *memStore) PutSenderKey(_ context.Context, g, u string, d []byte) error {
	m.senderKeys[g+"|"+u] = d
	return nil
}
func (m *memStore) GetSenderKey(_ context.Context, g, u string) ([]byte, error) {
	return m.senderKeys[g+"|"+u], nil
}
func (m *memStore) GetAppStateSyncKey(context.Context, []byte) (*store.AppStateSyncKey, error) {
	return &m.syncKey, nil
}

type step struct {
	Do, By, Peer, Type, Ciphertext, Plaintext, Distribution, Group, Sender string
}

type scenario struct {
	Name  string
	Setup int `json:"setup_steps"`
	In    struct {
		Parties map[string]struct {
			Address        string
			RegistrationID uint32 `json:"registration_id"`
			Identity       string `json:"identity_private"`
			SignedPreKey   struct {
				ID                 uint32
				Private, Signature string
			} `json:"signed_prekey"`
			PreKeys []struct {
				ID      uint32
				Private string
			} `json:"one_time_prekeys"`
		}
		Steps []step
	}
	Out struct {
		Steps []struct{ Ciphertext, Plaintext string }
	}
}

func (s *scenario) address(name string) *protocol.SignalAddress {
	user, device, _ := strings.Cut(s.In.Parties[name].Address, ":")
	return protocol.NewSignalAddress(user, uint32(must(strconv.Atoi(device))))
}

func (s *scenario) device(name string) (*store.Device, *memStore) {
	p := s.In.Parties[name]
	pair := func(priv string) *keys.KeyPair { return keys.NewKeyPairFromPrivateKey([32]byte(unhex(priv))) }
	mem := &memStore{sessions: map[string][]byte{}, senderKeys: map[string][]byte{}, identities: map[string][32]byte{}, preKeys: map[uint32]*keys.PreKey{}}
	for _, k := range p.PreKeys {
		mem.preKeys[k.ID] = &keys.PreKey{KeyPair: *pair(k.Private), KeyID: k.ID}
	}
	sig := [64]byte(unhex(p.SignedPreKey.Signature))
	d := &store.Device{IdentityKey: pair(p.Identity), RegistrationID: p.RegistrationID, SignedPreKey: &keys.PreKey{KeyPair: *pair(p.SignedPreKey.Private), KeyID: p.SignedPreKey.ID, Signature: &sig}}
	d.SetAllStores(mem)
	return d, mem
}

type seeded struct {
	label string
	pos   int
}

func (r *seeded) Read(p []byte) (int, error) {
	var out []byte
	for i := uint32(0); len(out) < r.pos+len(p); i++ {
		h := sha256.New()
		h.Write([]byte("parity:rand:" + r.label))
		_ = binary.Write(h, binary.BigEndian, i)
		out = h.Sum(out)
	}
	r.pos += copy(p, out[r.pos:])
	return len(p), nil
}

func loadScenario(file string) (s scenario) {
	must(0, json.Unmarshal(data(file), &s))
	return
}

func (s *scenario) setupBob(d *store.Device) {
	system := rand.Reader
	defer func() { rand.Reader = system }()
	for i, st := range s.In.Steps[:s.Setup] {
		if st.By != "bob" {
			continue
		}
		rand.Reader = &seeded{label: fmt.Sprintf("signal:%s:%d", s.Name, i)}
		switch st.Do {
		case "decrypt":
			s.decrypt(d, st.Type, unhex(st.Ciphertext))
		case "encrypt":
			got := s.encrypt(d, unhex(st.Plaintext))
			if hex.EncodeToString(got) != s.Out.Steps[i].Ciphertext {
				panic("setup diverged from the recorded scenario")
			}
		case "process_sender_key":
			msg := must(protocol.NewSenderKeyDistributionMessageFromBytes(unhex(st.Distribution), pbs.SenderKeyDistributionMessage))
			must(0, groups.NewGroupSessionBuilder(d, pbs).Process(ctx, protocol.NewSenderKeyName(st.Group, s.address("alice")), msg))
		}
	}
}

var pbs = store.SignalProtobufSerializer

func (s *scenario) cipher(d *store.Device) *session.Cipher {
	alice := s.address("alice")
	return session.NewCipher(session.NewBuilderFromSignal(d, alice, pbs), alice)
}

func (s *scenario) decrypt(d *store.Device, kind string, data []byte) []byte {
	if kind == "pkmsg" {
		return must(s.cipher(d).DecryptMessage(ctx, must(protocol.NewPreKeySignalMessageFromBytes(data, pbs.PreKeySignalMessage, pbs.SignalMessage))))
	}
	return must(s.cipher(d).Decrypt(ctx, must(protocol.NewSignalMessageFromBytes(data, pbs.SignalMessage))))
}

func (s *scenario) encrypt(d *store.Device, plain []byte) []byte {
	return must(s.cipher(d).Encrypt(ctx, plain)).Serialize()
}

type sample struct{ cipher, plain, reply, replyCipher []byte }

func snapshot(m map[string][]byte) map[string][]byte {
	out := map[string][]byte{}
	for k, v := range m {
		out[k] = bytes.Clone(v)
	}
	return out
}

func BenchmarkSignalDecryptDM(b *testing.B) {
	s := loadScenario("signal_dm.json")
	var samples []sample
	for i := s.Setup; i < len(s.In.Steps); i++ {
		samples = append(samples, sample{cipher: unhex(s.Out.Steps[i].Ciphertext), plain: unhex(s.In.Steps[i].Plaintext)})
	}
	d, mem := s.device("bob")
	s.setupBob(d)
	saved := snapshot(mem.sessions)
	b.ResetTimer()
	for i := range b.N {
		m := samples[i%len(samples)]
		if i%len(samples) == 0 {
			mem.sessions = snapshot(saved)
		}
		if !bytes.Equal(s.decrypt(d, "msg", m.cipher), m.plain) {
			b.Fatal("wrong plaintext")
		}
	}
}

func BenchmarkSignalRatchetDecryptAndReplyDM(b *testing.B) {
	s := loadScenario("signal_dm_ratchet.json")
	d, mem := s.device("bob")
	s.setupBob(d)
	var samples []sample
	var labels []string
	for i := s.Setup; i < len(s.In.Steps); i += 4 {
		samples = append(samples, sample{unhex(s.Out.Steps[i].Ciphertext), unhex(s.In.Steps[i].Plaintext), unhex(s.In.Steps[i+2].Plaintext), unhex(s.Out.Steps[i+2].Ciphertext)})
		labels = append(labels, fmt.Sprintf("signal:%s:%d", s.Name, i+1))
	}
	saved := snapshot(mem.sessions)
	system := rand.Reader
	defer func() { rand.Reader = system }()
	b.ResetTimer()
	for i := range b.N {
		j := i % len(samples)
		if j == 0 {
			mem.sessions = snapshot(saved)
		}
		rand.Reader = &seeded{label: labels[j]}
		if !bytes.Equal(s.decrypt(d, "msg", samples[j].cipher), samples[j].plain) || !bytes.Equal(s.encrypt(d, samples[j].reply), samples[j].replyCipher) {
			b.Fatal("wrong output")
		}
	}
}

func BenchmarkSignalDecryptGroup(b *testing.B) {
	s := loadScenario("signal_group.json")
	d, mem := s.device("bob")
	s.setupBob(d)
	var samples []sample
	for i := s.Setup; i < len(s.In.Steps); i++ {
		samples = append(samples, sample{cipher: unhex(s.Out.Steps[i].Ciphertext), plain: unhex(s.In.Steps[i].Plaintext)})
	}
	name := protocol.NewSenderKeyName(s.In.Steps[s.Setup].Group, s.address("alice"))
	saved := snapshot(mem.senderKeys)
	b.ResetTimer()
	for i := range b.N {
		m := samples[i%len(samples)]
		if i%len(samples) == 0 {
			mem.senderKeys = snapshot(saved)
		}
		msg := must(protocol.NewSenderKeyMessageFromBytes(m.cipher, pbs.SenderKeyMessage))
		if !bytes.Equal(must(groups.NewGroupCipher(groups.NewGroupSessionBuilder(d, pbs), name, d).Decrypt(ctx, msg)), m.plain) {
			b.Fatal("wrong plaintext")
		}
	}
}

func BenchmarkAppStatePatch1000(b *testing.B) {
	m := loadManifest().Appstate
	raw := data("appstate_1000.bin")
	d := &store.Device{}
	d.SetAllStores(&memStore{syncKey: store.AppStateSyncKey{Data: unhex(m.KeyData)}})
	b.SetBytes(int64(len(raw)))
	for b.Loop() {
		var patch waServerSync.SyncdPatch
		must(0, proto.Unmarshal(raw, &patch))
		muts, state, err := appstate.NewProcessor(d, waLog.Noop).DecodePatches(ctx, &appstate.PatchList{Name: appstate.WAPatchName(m.Name), Patches: []*waServerSync.SyncdPatch{&patch}}, appstate.HashState{}, true)
		must(0, err)
		if len(muts) != 1000 || hex.EncodeToString(state.Hash[:]) != m.ExpectedHash {
			b.Fatal("wrong state")
		}
	}
}

func BenchmarkMediaDecrypt64M(b *testing.B) {
	m := loadManifest().Media
	raw := data("media_64m.enc.bin")
	iv, cipherKey, macKey, _ := whatsmeow.ParityMediaKeys(unhex(m.MediaKey), m.Info)
	encHash, plainHash := [32]byte(unhex(m.FileEncSHA256)), [32]byte(unhex(m.FileSHA256))
	buf := make([]byte, len(raw))
	b.SetBytes(int64(len(raw)))
	b.ResetTimer()
	for range b.N {
		b.StopTimer()
		copy(buf, raw)
		b.StartTimer()
		file, mac := buf[:len(buf)-10], buf[len(buf)-10:]
		if sha256.Sum256(buf) != encHash {
			b.Fatal("wrong encrypted hash")
		}
		must(0, whatsmeow.ParityValidateMedia(iv, file, macKey, mac))
		if sha256.Sum256(must(cbcutil.Decrypt(cipherKey, iv, file))) != plainHash {
			b.Fatal("wrong hash")
		}
	}
}

func sqlDevice(b *testing.B, driver, params string) *store.Device {
	container := must(sqlstore.New(ctx, driver, "file:"+filepath.Join(b.TempDir(), "bench.db")+params, waLog.Noop))
	b.Cleanup(func() { _ = container.Close() })
	d := container.NewDevice()
	d.ID = &types.JID{User: "15550001111", Device: 7, Server: types.DefaultUserServer}
	d.Account = &waAdv.ADVSignedDeviceIdentity{Details: []byte{1}, AccountSignature: make([]byte, 64), AccountSignatureKey: make([]byte, 32), DeviceSignature: make([]byte, 64)}
	must(0, d.Save(ctx))
	return d
}

func BenchmarkSQLiteSession(b *testing.B) {
	blob := data("session_1k.bin")
	addresses := make([]string, 1000)
	for i := range addresses {
		addresses[i] = fmt.Sprintf("1000%011d_1:%d", i, i%5)
	}
	for _, drv := range []struct{ name, driver, params string }{
		{"modernc", "sqlite", "?_pragma=foreign_keys(1)&_pragma=busy_timeout(5000)&_pragma=journal_mode(WAL)"},
		{"mattn", "sqlite3", "?_foreign_keys=on&_busy_timeout=5000&_journal_mode=WAL"},
	} {
		d := sqlDevice(b, drv.driver, drv.params)
		for _, a := range addresses {
			must(0, d.Sessions.PutSession(ctx, a, blob))
		}
		b.Run("load/"+drv.name, func(b *testing.B) {
			for i := range b.N {
				if len(must(d.Sessions.GetSession(ctx, addresses[i%len(addresses)]))) != len(blob) {
					b.Fatal("wrong session")
				}
			}
		})
		b.Run("store/"+drv.name, func(b *testing.B) {
			for i := range b.N {
				must(0, d.Sessions.PutSession(ctx, addresses[i%len(addresses)], blob))
			}
		})
	}
}

func BenchmarkHistorySync(b *testing.B) {
	plain, packed := data("history_sync.bin"), data("history_sync.zlib.bin")
	check := func(b *testing.B, raw []byte) {
		var h waHistorySync.HistorySync
		must(0, proto.Unmarshal(raw, &h))
		if len(h.Conversations) != 60 {
			b.Fatal("wrong history")
		}
	}
	b.Run("protobuf", func(b *testing.B) {
		b.SetBytes(int64(len(plain)))
		for b.Loop() {
			check(b, plain)
		}
	})
	b.Run("inflate_and_protobuf", func(b *testing.B) {
		b.SetBytes(int64(len(plain)))
		for b.Loop() {
			check(b, must(io.ReadAll(must(zlib.NewReader(bytes.NewReader(packed))))))
		}
	})
}
