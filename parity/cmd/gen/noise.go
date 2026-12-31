package main

import (
	"context"
	"crypto/cipher"
	"errors"
	"fmt"
	"net/http"
	"net/http/httptest"
	"strings"
	"time"

	"github.com/coder/websocket"
	"go.mau.fi/libsignal/ecc"
	"google.golang.org/protobuf/proto"

	"go.mau.fi/whatsmeow"
	waBinary "go.mau.fi/whatsmeow/binary"
	"go.mau.fi/whatsmeow/proto/waCert"
	"go.mau.fi/whatsmeow/proto/waWa6"
	"go.mau.fi/whatsmeow/socket"
	"go.mau.fi/whatsmeow/types"
	"go.mau.fi/whatsmeow/util/gcmutil"
	"go.mau.fi/whatsmeow/util/keys"
	waLog "go.mau.fi/whatsmeow/util/log"
)

func init() {
	whatsmeow.WACertPubKey = *keyPair("cert-root").Pub
	generators = append(generators, generator{"noise", genNoise})
}

type certSpec struct {
	root, intermediate, leaf              *keys.KeyPair
	issuer, leafIssuer                    uint32
	notBefore, notAfter                   uint64
	leafNotBefore, leafNotAfter           uint64
	badIntermediateSig, badLeafSig, short bool
	missingLeaf, shortKey                 bool
}

func goodCert() certSpec {
	return certSpec{
		root: keyPair("cert-root"), intermediate: keyPair("cert-intermediate"), leaf: keyPair("server-static"),
		leafIssuer: 7, notBefore: 1577836800, notAfter: 4102444800, leafNotBefore: 1577836800, leafNotAfter: 4102444800,
	}
}

func sign(kp *keys.KeyPair, msg []byte) []byte {
	sig := ecc.CalculateSignature(ecc.NewDjbECPrivateKey(*kp.Priv), msg)
	return sig[:]
}

func (c certSpec) build() []byte {
	interKey := c.intermediate.Pub[:]
	if c.shortKey {
		interKey = interKey[:31]
	}
	inter := pb(&waCert.CertChain_NoiseCertificate_Details{
		Serial: proto.Uint32(7), IssuerSerial: proto.Uint32(c.issuer), Key: interKey,
		NotBefore: proto.Uint64(c.notBefore), NotAfter: proto.Uint64(c.notAfter),
	})
	leaf := pb(&waCert.CertChain_NoiseCertificate_Details{
		Serial: proto.Uint32(9), IssuerSerial: proto.Uint32(c.leafIssuer), Key: c.leaf.Pub[:],
		NotBefore: proto.Uint64(c.leafNotBefore), NotAfter: proto.Uint64(c.leafNotAfter),
	})
	interSig, leafSig := sign(c.root, inter), sign(c.intermediate, leaf)
	if c.badIntermediateSig {
		interSig = flip(interSig, 3)
	}
	if c.badLeafSig {
		leafSig = flip(leafSig, 3)
	}
	if c.short {
		leafSig = leafSig[:63]
	}
	chain := &waCert.CertChain{
		Intermediate: &waCert.CertChain_NoiseCertificate{Details: inter, Signature: interSig},
		Leaf:         &waCert.CertChain_NoiseCertificate{Details: leaf, Signature: leafSig},
	}
	if c.missingLeaf {
		chain.Leaf = nil
	}
	return pb(chain)
}

type fakeServer struct {
	eph, static *keys.KeyPair
	cert        []byte
	tamper      func([]byte) []byte

	http  *httptest.Server
	conn  *websocket.Conn
	ready chan error

	clientHello, serverHello, clientFinish []byte
	steps                                  []M
	fromClient, toClient                   cipher.AEAD
	fromClientKey, toClientKey             []byte
	recvCount, sendCount                   uint32
}

func (s *fakeServer) step(name string, nh *socket.NoiseHandshake) {
	hash, salt, counter := nh.ParityState()
	s.steps = append(s.steps, M{"step": name, "hash": hx(hash), "salt": hx(salt), "counter": counter})
}

func (s *fakeServer) read() ([]byte, error) {
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()
	_, data, err := s.conn.Read(ctx)
	return data, err
}

func (s *fakeServer) write(data []byte) error {
	n := len(data)
	return s.conn.Write(context.Background(), websocket.MessageBinary, append([]byte{byte(n >> 16), byte(n >> 8), byte(n)}, data...))
}

func (s *fakeServer) handshake() error {
	nh := socket.NewNoiseHandshake()
	nh.Start(socket.NoiseStartPattern, socket.WAConnHeader)
	s.step("start", nh)
	raw, err := s.read()
	if err != nil {
		return err
	}
	s.clientHello = raw
	var hello waWa6.HandshakeMessage
	must(0, proto.Unmarshal(raw[7:], &hello))
	clientEph := [32]byte(hello.GetClientHello().GetEphemeral())
	nh.Authenticate(clientEph[:])
	s.step("client_ephemeral", nh)
	nh.Authenticate(s.eph.Pub[:])
	s.step("server_ephemeral", nh)
	must(0, nh.MixSharedSecretIntoKey(*s.eph.Priv, clientEph))
	s.step("mix_ephemeral_ephemeral", nh)
	encStatic := nh.Encrypt(s.static.Pub[:])
	s.step("server_static", nh)
	must(0, nh.MixSharedSecretIntoKey(*s.static.Priv, clientEph))
	s.step("mix_ephemeral_static", nh)
	encCert := nh.Encrypt(s.cert)
	s.step("server_certificate", nh)
	s.serverHello = pb(&waWa6.HandshakeMessage{ServerHello: &waWa6.HandshakeMessage_ServerHello{
		Ephemeral: s.eph.Pub[:], Static: encStatic, Payload: encCert,
	}})
	if s.tamper != nil {
		s.serverHello = s.tamper(s.serverHello)
	}
	if err = s.write(s.serverHello); err != nil {
		return err
	}
	if raw, err = s.read(); err != nil {
		return err
	}
	s.clientFinish = raw
	var finish waWa6.HandshakeMessage
	must(0, proto.Unmarshal(raw[3:], &finish))
	clientStatic := must(nh.Decrypt(finish.GetClientFinish().GetStatic()))
	s.step("client_static", nh)
	must(0, nh.MixSharedSecretIntoKey(*s.eph.Priv, [32]byte(clientStatic)))
	s.step("mix_static_ephemeral", nh)
	must(nh.Decrypt(finish.GetClientFinish().GetPayload()))
	s.step("client_payload", nh)
	s.fromClientKey, s.toClientKey, err = nh.ParityFinalKeys()
	must(0, err)
	s.fromClient, s.toClient = must(gcmutil.Prepare(s.fromClientKey)), must(gcmutil.Prepare(s.toClientKey))
	return nil
}

func (s *fakeServer) recvNode() waBinary.Node {
	raw := must(s.read())
	plain := must(s.fromClient.Open(nil, socket.ParityIV(s.recvCount), raw[3:], nil))
	s.recvCount++
	return *must(waBinary.Unmarshal(must(waBinary.Unpack(plain))))
}

func (s *fakeServer) sendNode(n waBinary.Node) {
	sealed := s.toClient.Seal(nil, socket.ParityIV(s.sendCount), must(waBinary.Marshal(n)), nil)
	s.sendCount++
	must(0, s.write(sealed))
}

func (s *fakeServer) start() {
	s.ready = make(chan error, 1)
	s.http = httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		s.conn = must(websocket.Accept(w, r, &websocket.AcceptOptions{InsecureSkipVerify: true}))
		s.conn.SetReadLimit(-1)
		s.ready <- s.handshake()
		<-r.Context().Done()
	}))
}

func connect(cli *whatsmeow.Client, eph *keys.KeyPair, s *fakeServer) (cleanup func(), err error) {
	s.start()
	fs := socket.NewFrameSocket(waLog.Noop, http.DefaultClient)
	fs.URL = strings.Replace(s.http.URL, "http://", "ws://", 1)
	fs.HTTPHeaders = nil
	must(0, fs.Connect(context.Background()))
	cleanup = func() {
		fs.Close(0)
		s.conn.CloseNow()
		s.http.CloseClientConnections()
	}
	_, err = cli.DangerousInternals().DoHandshake(fs, *eph)
	if err != nil {
		cleanup()
		return func() {}, err
	}
	must(0, <-s.ready)
	return
}

func newServer() *fakeServer {
	return &fakeServer{eph: keyPair("server-ephemeral"), static: keyPair("server-static"), cert: goodCert().build()}
}

func tamperHello(fn func(*waWa6.HandshakeMessage_ServerHello)) func([]byte) []byte {
	return func(data []byte) []byte {
		var msg waWa6.HandshakeMessage
		must(0, proto.Unmarshal(data, &msg))
		fn(msg.ServerHello)
		return pb(&msg)
	}
}

func genNoise(a *Area) {
	jid := types.JID{User: "15550001111", Device: 7, Server: types.DefaultUserServer}
	run := func(name string, id *types.JID, s *fakeServer, wantErr bool) {
		dev, _ := newDevice("alice", id, types.EmptyJID)
		cli := newClient(dev)
		eph := keyPair("client-ephemeral")
		payload := pb(dev.GetClientPayload())
		cleanup, err := connect(cli, eph, s)
		defer cleanup()
		in := M{
			"pattern": hx([]byte(socket.NoiseStartPattern)), "header": hx(socket.WAConnHeader),
			"client_ephemeral_private": hx(eph.Priv[:]), "client_static_private": hx(dev.NoiseKey.Priv[:]),
			"certificate_root_public": hx(whatsmeow.WACertPubKey[:]), "server_hello": hx(s.serverHello), "client_payload": hx(payload),
		}
		out := M{
			"client_hello_frame": hx(s.clientHello), "client_finish_frame": hx(s.clientFinish), "steps": s.steps,
			"write_key": hx(s.fromClientKey), "read_key": hx(s.toClientKey),
		}
		a.add(name, "noise_handshake", in, out, err)
		check((err != nil) == wantErr, fmt.Sprintf("handshake %s: %v", name, err))
	}
	run("handshake/registration", nil, newServer(), false)
	run("handshake/login", &jid, newServer(), false)
	for _, t := range []struct {
		name   string
		tamper func([]byte) []byte
	}{
		{"bad_static_tag", tamperHello(func(h *waWa6.HandshakeMessage_ServerHello) { h.Static = flip(h.Static, -1) })},
		{"bad_payload_tag", tamperHello(func(h *waWa6.HandshakeMessage_ServerHello) { h.Payload = flip(h.Payload, -1) })},
		{"bad_ephemeral", tamperHello(func(h *waWa6.HandshakeMessage_ServerHello) { h.Ephemeral = flip(h.Ephemeral, 0) })},
		{"ephemeral_zero", tamperHello(func(h *waWa6.HandshakeMessage_ServerHello) { h.Ephemeral = make([]byte, 32) })},
		{"ephemeral_short", tamperHello(func(h *waWa6.HandshakeMessage_ServerHello) { h.Ephemeral = h.Ephemeral[:31] })},
		{"missing_static", tamperHello(func(h *waWa6.HandshakeMessage_ServerHello) { h.Static = nil })},
		{"missing_payload", tamperHello(func(h *waWa6.HandshakeMessage_ServerHello) { h.Payload = nil })},
		{"static_truncated", tamperHello(func(h *waWa6.HandshakeMessage_ServerHello) { h.Static = h.Static[:20] })},
		{"empty_message", func([]byte) []byte { return []byte{} }},
		{"invalid_protobuf", func(b []byte) []byte { return b[:len(b)-1] }},
	} {
		s := newServer()
		s.tamper = t.tamper
		run("handshake/bad/"+t.name, nil, s, true)
	}

	certCase := func(name string, edit func(*certSpec), wantErr bool) {
		spec := goodCert()
		edit(&spec)
		data := spec.build()
		static := keyPair("server-static").Pub[:]
		err := whatsmeow.ParityVerifyServerCert(data, static)
		if err != nil && strings.Contains(err.Error(), "current time") {
			head, _, _ := strings.Cut(err.Error(), " (current time")
			err = errors.New(head)
		}
		a.add("certificate/"+name, "certificate_verify", M{"root_public": hx(whatsmeow.WACertPubKey[:]), "certificate": hx(data), "server_static": hx(static)}, M{"valid": true}, err)
		check((err != nil) == wantErr, fmt.Sprintf("certificate %s: %v", name, err))
	}
	certCase("valid", func(*certSpec) {}, false)
	certCase("bad/intermediate_signature", func(c *certSpec) { c.badIntermediateSig = true }, true)
	certCase("bad/leaf_signature", func(c *certSpec) { c.badLeafSig = true }, true)
	certCase("bad/leaf_signature_length", func(c *certSpec) { c.short = true }, true)
	certCase("bad/other_root", func(c *certSpec) { c.root = keyPair("other-root") }, true)
	certCase("bad/issuer_serial", func(c *certSpec) { c.issuer = 1 }, true)
	certCase("bad/leaf_issuer_serial", func(c *certSpec) { c.leafIssuer = 8 }, true)
	certCase("bad/static_key_mismatch", func(c *certSpec) { c.leaf = keyPair("other-static") }, true)
	certCase("bad/intermediate_key_length", func(c *certSpec) { c.shortKey = true }, true)
	certCase("bad/missing_leaf", func(c *certSpec) { c.missingLeaf = true }, true)
	certCase("bad/intermediate_expired", func(c *certSpec) { c.notBefore, c.notAfter = 946684800, 978307200 }, true)
	certCase("bad/intermediate_not_valid_yet", func(c *certSpec) { c.notBefore = 4070908800 }, true)
	certCase("bad/leaf_expired", func(c *certSpec) { c.leafNotBefore, c.leafNotAfter = 946684800, 978307200 }, true)
	certCase("bad/leaf_not_valid_yet", func(c *certSpec) { c.leafNotBefore = 4070908800 }, true)

	key := seed("transport-key", 32)
	aead := must(gcmutil.Prepare(key))
	frames := func(name string, start uint32, plain [][]byte, tamper map[int]func([]byte) []byte) {
		var sent []string
		var expected []any
		for i, p := range plain {
			ct := aead.Seal(nil, socket.ParityIV(start+uint32(i)), p, nil)
			if fn := tamper[i]; fn != nil {
				ct = fn(ct)
			}
			sent = append(sent, hx(ct))
			got, err := aead.Open(nil, socket.ParityIV(start+uint32(i)), ct, nil)
			if err != nil {
				expected = append(expected, nil)
			} else {
				expected = append(expected, hx(got))
			}
		}
		a.add("transport/"+name, "noise_frames", M{"key": hx(key), "counter": start, "frames": sent}, M{"plaintexts": expected}, nil)
	}
	three := [][]byte{seed("f0", 20), {}, seed("f2", 300)}
	frames("in_order", 0, three, nil)
	frames("counter_carry", 255, three, nil)
	frames("counter_u32", 1<<32-2, three, nil)
	frames("bad_frame_still_counts", 0, three, map[int]func([]byte) []byte{1: func(b []byte) []byte { return flip(b, -1) }})
	frames("short_frame_still_counts", 0, three, map[int]func([]byte) []byte{0: func(b []byte) []byte { return b[:10] }})

	frame := func(n int) []byte {
		return append([]byte{byte(n >> 16), byte(n >> 8), byte(n)}, seed(fmt.Sprintf("frame-%d", n), n)...)
	}
	joined := cat(frame(5), frame(0), frame(300))
	split := func(name string, chunks ...[]byte) {
		a.add("frames/"+name, "frame_split", M{"chunks": hxs(chunks)}, M{"frames": hxs(socket.ParitySplit(chunks))}, nil)
	}
	split("single", frame(5))
	split("three_in_one_chunk", joined)
	split("body_in_two_chunks", joined[:100], joined[100:])
	split("header_split_1", joined[:1], joined[1:])
	split("header_split_2", joined[:2], joined[2:])
	split("header_only_then_body", joined[:3], joined[3:])
	split("chunk_ends_and_starts_frames", joined[:9], joined[9:50], joined[50:])
	split("incomplete", joined[:200])
	bytewise := make([][]byte, 0, 40)
	short := cat(frame(5), frame(12))
	for i := range short {
		bytewise = append(bytewise, short[i:i+1])
	}
	split("byte_by_byte", bytewise...)
	split("length_over_u16", frame(70000))
}
