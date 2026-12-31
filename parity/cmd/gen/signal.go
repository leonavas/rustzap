package main

import (
	"bytes"
	"context"
	"encoding/hex"
	"fmt"

	"go.mau.fi/libsignal/ecc"
	"go.mau.fi/libsignal/groups"
	"go.mau.fi/libsignal/keys/identity"
	"go.mau.fi/libsignal/keys/prekey"
	"go.mau.fi/libsignal/logger"
	"go.mau.fi/libsignal/protocol"
	"go.mau.fi/libsignal/session"
	"go.mau.fi/libsignal/util/optional"

	"go.mau.fi/whatsmeow/store"
	"go.mau.fi/whatsmeow/types"
	"go.mau.fi/whatsmeow/util/keys"
)

type quietLog struct{}

func (quietLog) Debug(string, string)   {}
func (quietLog) Info(string, string)    {}
func (quietLog) Warning(string, string) {}
func (quietLog) Error(string, string)   {}
func (quietLog) Configure(string)       {}

func init() {
	var quiet logger.Loggable = quietLog{}
	logger.Setup(&quiet)
	generators = append(generators, generator{"signal", genSignal}, generator{"signal_group", genSignalGroup})
}

var pbs = store.SignalProtobufSerializer

type drawn struct {
	step int
	log  []byte
}

type party struct {
	name  string
	dev   *store.Device
	mem   *memStore
	jid   types.JID
	draws []drawn
}

type message struct {
	kind string
	data []byte
}

type scenario struct {
	name    string
	parties map[string]*party
	in, out []any
}

func newScenario(name string, names ...string) *scenario {
	s := &scenario{name: name, parties: map[string]*party{}}
	for i, n := range names {
		jid := types.JID{User: fmt.Sprintf("10000000000000%d", i+1), Device: uint16(i * 3), Server: types.HiddenUserServer}
		dev, mem := newDevice(n, &jid, jid)
		dev.RegistrationID = uint32(1000 + i)
		for id := uint32(1); id <= 3; id++ {
			mem.preKeys[id] = &keys.PreKey{KeyPair: *keyPair(fmt.Sprintf("%s-prekey-%d", n, id)), KeyID: id}
		}
		s.parties[n] = &party{name: n, dev: dev, mem: mem, jid: jid}
	}
	return s
}

func (s *scenario) step(in M, by string, fn func() (M, error)) (M, bool) {
	p := s.parties[by]
	in["by"] = by
	var out M
	var err error
	log := withRandom(fmt.Sprintf("signal:%s:%d", s.name, len(s.in)), func() { out, err = guard(fn) })
	p.draws = append(p.draws, drawn{len(s.in), log})
	if err != nil {
		out = M{"err": errText(err)}
	}
	s.in, s.out = append(s.in, in), append(s.out, out)
	return out, err == nil
}

func (s *scenario) reveal(by, field string, pub [32]byte) {
	for _, d := range s.parties[by].draws {
		for i := 0; i+32 <= len(d.log); i++ {
			kp := keys.NewKeyPairFromPrivateKey([32]byte(clampedPrivate(d.log[i : i+32])))
			if *kp.Pub == pub {
				s.in[d.step].(M)[field] = hx(kp.Priv[:])
				return
			}
		}
	}
	panic("private key of a wire key was not found: " + s.name)
}

func (s *scenario) finish(a *Area, op string) {
	parties := M{}
	for n, p := range s.parties {
		pre := []any{}
		for id := uint32(1); id <= 3; id++ {
			pre = append(pre, M{"id": id, "private": hx(keyPair(fmt.Sprintf("%s-prekey-%d", n, id)).Priv[:])})
		}
		parties[n] = M{
			"address": p.jid.SignalAddress().String(), "registration_id": p.dev.RegistrationID, "identity_private": hx(p.dev.IdentityKey.Priv[:]),
			"signed_prekey":    M{"id": p.dev.SignedPreKey.KeyID, "private": hx(p.dev.SignedPreKey.Priv[:]), "signature": hx(p.dev.SignedPreKey.Signature[:])},
			"one_time_prekeys": pre,
		}
	}
	a.add(s.name, op, M{"parties": parties, "steps": s.in}, M{"steps": s.out}, nil)
}

func (s *scenario) bundle(by, peer string, preKeyID uint32, edit func(M)) bool {
	p, q := s.parties[by], s.parties[peer]
	in := M{
		"do": "process_bundle", "peer": peer, "registration_id": q.dev.RegistrationID, "identity_public": hx(q.dev.IdentityKey.Pub[:]),
		"signed_prekey_id": q.dev.SignedPreKey.KeyID, "signed_prekey_public": hx(q.dev.SignedPreKey.Pub[:]), "signed_prekey_signature": hx(q.dev.SignedPreKey.Signature[:]),
		"prekey_id": nil, "prekey_public": nil,
	}
	if preKeyID != 0 {
		in["prekey_id"], in["prekey_public"] = preKeyID, hx(keyPair(fmt.Sprintf("%s-prekey-%d", peer, preKeyID)).Pub[:])
	}
	if edit != nil {
		edit(in)
	}
	point := func(v any) ecc.ECPublicKeyable { return ecc.NewDjbECPublicKey([32]byte(unhex(v.(string)))) }
	id, pre := optional.NewEmptyUint32(), ecc.ECPublicKeyable(nil)
	if in["prekey_id"] != nil {
		id, pre = optional.NewOptionalUint32(in["prekey_id"].(uint32)), point(in["prekey_public"])
	}
	b := prekey.NewBundle(q.dev.RegistrationID, uint32(q.jid.Device), id, in["signed_prekey_id"].(uint32), pre, point(in["signed_prekey_public"]),
		[64]byte(unhex(in["signed_prekey_signature"].(string))), identity.NewKey(point(in["identity_public"])))
	_, ok := s.step(in, by, func() (M, error) {
		return M{}, session.NewBuilderFromSignal(p.dev, q.jid.SignalAddress(), pbs).ProcessBundle(context.Background(), b)
	})
	return ok
}

func (s *scenario) encrypt(by, peer string, plain []byte) message {
	p, q := s.parties[by], s.parties[peer]
	var msg protocol.CiphertextMessage
	kind := "msg"
	_, ok := s.step(M{"do": "encrypt", "peer": peer, "plaintext": hx(plain)}, by, func() (M, error) {
		var err error
		msg, err = session.NewCipher(session.NewBuilderFromSignal(p.dev, q.jid.SignalAddress(), pbs), q.jid.SignalAddress()).Encrypt(context.Background(), plain)
		if err != nil {
			return nil, err
		}
		if msg.Type() == protocol.PREKEY_TYPE {
			kind = "pkmsg"
		}
		return M{"type": kind, "ciphertext": hx(msg.Serialize())}, nil
	})
	if !ok {
		return message{}
	}
	data := msg.Serialize()
	var ratchet ecc.ECPublicKeyable
	if kind == "pkmsg" {
		m := must(protocol.NewPreKeySignalMessageFromBytes(data, pbs.PreKeySignalMessage, pbs.SignalMessage))
		s.reveal(by, "new_base_private", m.BaseKey().PublicKey())
		ratchet = m.WhisperMessage().SenderRatchetKey()
	} else {
		ratchet = must(protocol.NewSignalMessageFromBytes(data, pbs.SignalMessage)).SenderRatchetKey()
	}
	s.reveal(by, "new_ratchet_private", ratchet.PublicKey())
	return message{kind, data}
}

func (s *scenario) advance(by, peer string, count int) {
	p, q := s.parties[by], s.parties[peer]
	s.step(M{"do": "advance", "peer": peer, "count": count}, by, func() (M, error) {
		c := session.NewCipher(session.NewBuilderFromSignal(p.dev, q.jid.SignalAddress(), pbs), q.jid.SignalAddress())
		for range count {
			must(c.Encrypt(context.Background(), nil))
		}
		return M{}, nil
	})
}

func (s *scenario) decrypt(by, peer string, m message, want bool) {
	p, q := s.parties[by], s.parties[peer]
	_, ok := s.step(M{"do": "decrypt", "peer": peer, "type": m.kind, "ciphertext": hx(m.data)}, by, func() (M, error) {
		ctx := context.Background()
		c := session.NewCipher(session.NewBuilderFromSignal(p.dev, q.jid.SignalAddress(), pbs), q.jid.SignalAddress())
		var plain []byte
		if m.kind == "pkmsg" {
			msg, err := protocol.NewPreKeySignalMessageFromBytes(clone(m.data), pbs.PreKeySignalMessage, pbs.SignalMessage)
			if err != nil {
				return nil, err
			}
			if plain, err = c.DecryptMessage(ctx, msg); err != nil {
				return nil, err
			}
		} else {
			msg, err := protocol.NewSignalMessageFromBytes(clone(m.data), pbs.SignalMessage)
			if err != nil {
				return nil, err
			}
			if plain, err = c.Decrypt(ctx, msg); err != nil {
				return nil, err
			}
		}
		return M{"plaintext": hx(plain)}, nil
	})
	if ok != want {
		panic(fmt.Sprintf("signal %s step %d: %v", s.name, len(s.in)-1, s.out[len(s.out)-1]))
	}
}

func (s *scenario) send(from, to, text string) {
	s.decrypt(to, from, s.encrypt(from, to, []byte(text)), true)
}

func ident(k ecc.ECPublicKeyable) []byte {
	b := k.PublicKey()
	return b[:]
}

func unhex(v string) []byte { return must(hex.DecodeString(v)) }

func genSignal(a *Area) {
	run := func(name string, fn func(s *scenario)) {
		s := newScenario(name, "alice", "bob")
		fn(s)
		s.finish(a, "signal_session")
	}
	open := func(s *scenario) {
		s.bundle("alice", "bob", 1, nil)
		s.send("alice", "bob", "hello")
		s.send("bob", "alice", "hi")
	}
	many := func(s *scenario, from, to string, n int, label string) []message {
		out := make([]message, n)
		for i := range out {
			out[i] = s.encrypt(from, to, fmt.Appendf(nil, "%s %d", label, i))
		}
		return out
	}

	run("start/one_time_prekey", func(s *scenario) {
		s.bundle("alice", "bob", 1, nil)
		s.send("alice", "bob", "first")
		s.send("alice", "bob", "second before any reply")
		s.send("bob", "alice", "reply")
		s.send("alice", "bob", "no longer a prekey message")
	})
	run("start/no_one_time_prekey", func(s *scenario) {
		s.bundle("alice", "bob", 0, nil)
		s.send("alice", "bob", "first")
		s.send("bob", "alice", "reply")
	})
	run("start/bob_initiates", func(s *scenario) {
		s.bundle("bob", "alice", 2, nil)
		s.send("bob", "alice", "first")
		s.send("alice", "bob", "reply")
		s.send("bob", "alice", "third")
	})
	run("start/both_initiate", func(s *scenario) {
		s.bundle("alice", "bob", 1, nil)
		s.bundle("bob", "alice", 1, nil)
		ma, mb := s.encrypt("alice", "bob", []byte("from alice")), s.encrypt("bob", "alice", []byte("from bob"))
		s.decrypt("bob", "alice", ma, true)
		s.decrypt("alice", "bob", mb, true)
		for i := range 3 {
			s.send("alice", "bob", fmt.Sprintf("a%d", i))
			s.send("bob", "alice", fmt.Sprintf("b%d", i))
		}
	})
	run("start/first_message_lost", func(s *scenario) {
		s.bundle("alice", "bob", 1, nil)
		m := many(s, "alice", "bob", 3, "pre")
		s.decrypt("bob", "alice", m[2], true)
		s.decrypt("bob", "alice", m[0], true)
		s.send("bob", "alice", "reply")
		s.decrypt("bob", "alice", m[1], true)
	})
	run("start/new_session_over_old", func(s *scenario) {
		open(s)
		late := s.encrypt("alice", "bob", []byte("late message of the old session"))
		s.bundle("alice", "bob", 2, nil)
		s.send("alice", "bob", "new session")
		s.decrypt("bob", "alice", late, true)
		s.send("bob", "alice", "reply")
		s.send("alice", "bob", "again")
	})

	run("ratchet/ping_pong", func(s *scenario) {
		open(s)
		for i := range 8 {
			s.send("alice", "bob", fmt.Sprintf("ping %d", i))
			s.send("bob", "alice", fmt.Sprintf("pong %d", i))
		}
	})
	run("ratchet/plaintext_sizes", func(s *scenario) {
		open(s)
		for _, n := range []int{0, 1, 15, 16, 17, 255, 5000} {
			s.decrypt("bob", "alice", s.encrypt("alice", "bob", seed("signal-plain", n)), true)
		}
	})
	run("ratchet/out_of_order", func(s *scenario) {
		open(s)
		m := many(s, "alice", "bob", 10, "ooo")
		for _, i := range []int{0, 5, 3, 9, 1, 2, 4, 8, 6, 7} {
			s.decrypt("bob", "alice", m[i], true)
		}
	})
	run("ratchet/skipped_across_ratchets", func(s *scenario) {
		open(s)
		first := many(s, "alice", "bob", 4, "chain 1")
		s.decrypt("bob", "alice", first[1], true)
		s.send("bob", "alice", "turn")
		second := many(s, "alice", "bob", 3, "chain 2")
		s.decrypt("bob", "alice", second[2], true)
		s.send("bob", "alice", "turn again")
		s.send("alice", "bob", "chain 3")
		for _, m := range []message{first[3], second[0], first[0], second[1], first[2]} {
			s.decrypt("bob", "alice", m, true)
		}
	})
	run("ratchet/old_chain_after_five_ratchets", func(s *scenario) {
		open(s)
		old := many(s, "alice", "bob", 2, "old")
		s.decrypt("bob", "alice", old[1], true)
		for i := range 4 {
			s.send("bob", "alice", fmt.Sprintf("b%d", i))
			s.send("alice", "bob", fmt.Sprintf("a%d", i))
		}
		s.decrypt("bob", "alice", old[0], true)
	})
	for _, gap := range []struct {
		n    int
		want bool
	}{{1999, true}, {2000, true}, {2001, false}} {
		run(fmt.Sprintf("ratchet/gap_%d", gap.n), func(s *scenario) {
			open(s)
			first := s.encrypt("alice", "bob", []byte("before the gap"))
			s.advance("alice", "bob", gap.n-1)
			s.decrypt("bob", "alice", s.encrypt("alice", "bob", []byte("after the gap")), gap.want)
			s.decrypt("bob", "alice", first, true)
		})
	}

	run("bad/message_tampering", func(s *scenario) {
		open(s)
		m := s.encrypt("alice", "bob", []byte("good"))
		for _, i := range []int{0, 5, 40, -9, -1} {
			s.decrypt("bob", "alice", message{"msg", flip(m.data, i)}, false)
		}
		for _, n := range []int{0, 1, 8, 9, 30, len(m.data) - 1} {
			s.decrypt("bob", "alice", message{"msg", m.data[:n]}, false)
		}
		s.decrypt("bob", "alice", message{"msg", append(clone(m.data), 0)}, false)
		s.decrypt("bob", "alice", m, true)
		s.decrypt("bob", "alice", m, false)
		s.send("bob", "alice", "session still works")
	})
	run("bad/duplicate_after_ratchet", func(s *scenario) {
		open(s)
		m := s.encrypt("alice", "bob", []byte("once"))
		s.decrypt("bob", "alice", m, true)
		s.send("bob", "alice", "turn")
		s.send("alice", "bob", "turn")
		s.decrypt("bob", "alice", m, false)
	})
	run("bad/reflected_message", func(s *scenario) {
		open(s)
		s.decrypt("alice", "bob", s.encrypt("alice", "bob", []byte("mine")), false)
	})
	run("bad/no_session", func(s *scenario) {
		other := newScenario("bad/no_session/source", "alice", "bob")
		open(other)
		s.decrypt("bob", "alice", other.encrypt("alice", "bob", []byte("no session")), false)
		s.encrypt("bob", "alice", []byte("no session"))
		check(s.out[len(s.out)-1].(M)["err"] != nil, "encrypt without session must fail")
	})
	run("bad/prekey_message", func(s *scenario) {
		s.bundle("alice", "bob", 1, nil)
		m := s.encrypt("alice", "bob", []byte("first"))
		parsed := must(protocol.NewPreKeySignalMessageFromBytes(m.data, pbs.PreKeySignalMessage, pbs.SignalMessage))
		for _, field := range [][]byte{parsed.WhisperMessage().Serialize(), ident(parsed.BaseKey()), ident(parsed.IdentityKey().PublicKey())} {
			at := bytes.Index(m.data, field)
			check(at > 0, "field not found in prekey message")
			s.decrypt("bob", "alice", message{"pkmsg", flip(m.data, at+len(field)-1)}, false)
		}
		for _, n := range []int{0, 1, 20, len(m.data) - 1} {
			s.decrypt("bob", "alice", message{"pkmsg", m.data[:n]}, false)
		}
		s.decrypt("bob", "alice", m, true)
		s.decrypt("bob", "alice", m, false)
		s.send("bob", "alice", "session still works")
	})
	run("bad/unknown_one_time_prekey", func(s *scenario) {
		s.bundle("alice", "bob", 1, func(in M) { in["prekey_id"], in["prekey_public"] = uint32(9), hx(keyPair("bob-prekey-9").Pub[:]) })
		s.decrypt("bob", "alice", s.encrypt("alice", "bob", []byte("first")), false)
	})
	run("bad/wrong_one_time_prekey", func(s *scenario) {
		s.bundle("alice", "bob", 1, func(in M) { in["prekey_public"] = hx(keyPair("bob-prekey-2").Pub[:]) })
		s.decrypt("bob", "alice", s.encrypt("alice", "bob", []byte("first")), false)
	})
	run("bad/bundle_signature", func(s *scenario) {
		check(!s.bundle("alice", "bob", 1, func(in M) {
			in["signed_prekey_signature"] = hx(flip(s.parties["bob"].dev.SignedPreKey.Signature[:], 0))
		}), "bad bundle signature")
		check(!s.bundle("alice", "bob", 1, func(in M) { in["signed_prekey_public"] = hx(keyPair("bob-prekey-2").Pub[:]) }), "bad signed prekey")
		check(!s.bundle("alice", "bob", 1, func(in M) { in["identity_public"] = hx(keyPair("bob-prekey-2").Pub[:]) }), "bad bundle identity")
		check(s.bundle("alice", "bob", 1, nil), "good bundle")
		s.send("alice", "bob", "works")
	})
	run("bad/untrusted_identity", func(s *scenario) {
		store := func(by, peer string, key *keys.KeyPair) {
			s.step(M{"do": "store_identity", "peer": peer, "identity_public": hx(key.Pub[:])}, by, func() (M, error) {
				s.parties[by].mem.identities[s.parties[peer].jid.SignalAddress().String()] = *key.Pub
				return M{}, nil
			})
		}
		store("alice", "bob", keyPair("old-bob"))
		check(!s.bundle("alice", "bob", 1, nil), "untrusted bundle")
		store("alice", "bob", s.parties["bob"].dev.IdentityKey)
		check(s.bundle("alice", "bob", 1, nil), "trusted bundle")
		m := s.encrypt("alice", "bob", []byte("first"))
		store("bob", "alice", keyPair("old-alice"))
		s.decrypt("bob", "alice", m, false)
		store("bob", "alice", s.parties["alice"].dev.IdentityKey)
		s.decrypt("bob", "alice", m, true)
	})
}

const groupID = "120363000000000001@g.us"

func (s *scenario) senderName(sender string) *protocol.SenderKeyName {
	return protocol.NewSenderKeyName(groupID, s.parties[sender].jid.SignalAddress())
}

func (s *scenario) createKey(by string) []byte {
	p := s.parties[by]
	var msg *protocol.SenderKeyDistributionMessage
	in := M{"do": "create_sender_key", "group": groupID}
	s.step(in, by, func() (M, error) {
		var err error
		msg, err = groups.NewGroupSessionBuilder(p.dev, pbs).Create(context.Background(), s.senderName(by))
		if err != nil {
			return nil, err
		}
		return M{"distribution": hx(msg.Serialize()), "iteration": msg.Iteration()}, nil
	})
	if msg.Iteration() == 0 && in["new_signing_private"] == nil {
		s.reveal(by, "new_signing_private", msg.SignatureKey().PublicKey())
		if in["new_signing_private"] != nil {
			in["new_key_id"], in["new_chain_key"] = msg.ID(), hx(msg.ChainKey())
		}
	}
	return msg.Serialize()
}

func (s *scenario) processKey(by, sender string, data []byte, want bool) {
	_, ok := s.step(M{"do": "process_sender_key", "group": groupID, "sender": sender, "distribution": hx(data)}, by, func() (M, error) {
		msg, err := protocol.NewSenderKeyDistributionMessageFromBytes(clone(data), pbs.SenderKeyDistributionMessage)
		if err != nil {
			return nil, err
		}
		return M{}, groups.NewGroupSessionBuilder(s.parties[by].dev, pbs).Process(context.Background(), s.senderName(sender), msg)
	})
	check(ok == want, fmt.Sprintf("%s: process sender key: %v", s.name, s.out[len(s.out)-1]))
}

func (s *scenario) groupCipher(by, sender string) *groups.GroupCipher {
	d := s.parties[by].dev
	return groups.NewGroupCipher(groups.NewGroupSessionBuilder(d, pbs), s.senderName(sender), d)
}

func (s *scenario) groupEncrypt(by string, plain []byte) []byte {
	in := M{"do": "encrypt_group", "group": groupID, "plaintext": hx(plain)}
	var data []byte
	_, ok := s.step(in, by, func() (M, error) {
		msg, err := s.groupCipher(by, by).Encrypt(context.Background(), plain)
		if err != nil {
			return nil, err
		}
		data = msg.SignedSerialize()
		return M{"ciphertext": hx(data)}, nil
	})
	if !ok {
		return nil
	}
	draws := s.parties[by].draws
	random := draws[len(draws)-1].log
	check(len(random) == 64, "unexpected signature randomness")
	in["signature_random"] = hx(random)
	return data
}

func (s *scenario) groupAdvance(by string, count int) {
	s.step(M{"do": "advance_group", "group": groupID, "count": count}, by, func() (M, error) {
		c := s.groupCipher(by, by)
		for range count {
			must(c.Encrypt(context.Background(), nil))
		}
		return M{}, nil
	})
}

func (s *scenario) groupDecrypt(by, sender string, data []byte, want bool) {
	_, ok := s.step(M{"do": "decrypt_group", "group": groupID, "sender": sender, "ciphertext": hx(data)}, by, func() (M, error) {
		msg, err := protocol.NewSenderKeyMessageFromBytes(clone(data), pbs.SenderKeyMessage)
		if err != nil {
			return nil, err
		}
		plain, err := s.groupCipher(by, sender).Decrypt(context.Background(), msg)
		return M{"plaintext": hx(plain)}, err
	})
	if ok != want {
		panic(fmt.Sprintf("signal group %s step %d: %v", s.name, len(s.in)-1, s.out[len(s.out)-1]))
	}
}

func genSignalGroup(a *Area) {
	run := func(name string, fn func(s *scenario)) {
		s := newScenario(name, "alice", "bob", "carol")
		fn(s)
		s.finish(a, "signal_group")
	}
	share := func(s *scenario, from string, to ...string) {
		d := s.createKey(from)
		for _, t := range to {
			s.processKey(t, from, d, true)
		}
	}
	many := func(s *scenario, by string, n int) [][]byte {
		out := make([][]byte, n)
		for i := range out {
			out[i] = s.groupEncrypt(by, fmt.Appendf(nil, "group %d", i))
		}
		return out
	}
	run("two_receivers", func(s *scenario) {
		share(s, "alice", "bob", "carol")
		for _, m := range many(s, "alice", 4) {
			s.groupDecrypt("bob", "alice", m, true)
			s.groupDecrypt("carol", "alice", m, true)
		}
	})
	run("three_senders", func(s *scenario) {
		share(s, "alice", "bob", "carol")
		share(s, "bob", "alice", "carol")
		share(s, "carol", "alice", "bob")
		for _, from := range []string{"alice", "bob", "carol", "alice"} {
			m := s.groupEncrypt(from, []byte("from "+from))
			for _, to := range []string{"alice", "bob", "carol"} {
				if to != from {
					s.groupDecrypt(to, from, m, true)
				}
			}
		}
	})
	run("plaintext_sizes", func(s *scenario) {
		share(s, "alice", "bob")
		for _, n := range []int{0, 1, 15, 16, 17, 255, 5000} {
			s.groupDecrypt("bob", "alice", s.groupEncrypt("alice", seed("group-plain", n)), true)
		}
	})
	run("out_of_order", func(s *scenario) {
		share(s, "alice", "bob")
		m := many(s, "alice", 8)
		for _, i := range []int{0, 5, 3, 7, 1, 2, 6, 4} {
			s.groupDecrypt("bob", "alice", m[i], true)
		}
		s.groupDecrypt("bob", "alice", m[3], false)
	})
	run("late_joiner", func(s *scenario) {
		share(s, "alice", "bob")
		old := many(s, "alice", 3)
		share(s, "alice", "carol")
		m := s.groupEncrypt("alice", []byte("carol can read this"))
		s.groupDecrypt("carol", "alice", m, true)
		s.groupDecrypt("carol", "alice", old[2], false)
		s.groupDecrypt("bob", "alice", m, true)
		s.groupDecrypt("bob", "alice", old[0], true)
	})
	run("rotated_key", func(s *scenario) {
		share(s, "alice", "bob")
		old := many(s, "alice", 2)
		s.step(M{"do": "forget_sender_key", "group": groupID}, "alice", func() (M, error) {
			name := s.senderName("alice")
			delete(s.parties["alice"].mem.senderKeys, name.GroupID()+"|"+name.Sender().String())
			return M{}, nil
		})
		share(s, "alice", "bob")
		s.groupDecrypt("bob", "alice", s.groupEncrypt("alice", []byte("new key")), true)
		s.groupDecrypt("bob", "alice", old[1], true)
		s.groupDecrypt("bob", "alice", old[0], true)
		s.groupDecrypt("bob", "alice", s.groupEncrypt("alice", []byte("new key again")), true)
	})
	run("same_distribution_twice", func(s *scenario) {
		d := s.createKey("alice")
		s.processKey("bob", "alice", d, true)
		m := many(s, "alice", 3)
		s.groupDecrypt("bob", "alice", m[0], true)
		s.processKey("bob", "alice", d, true)
		s.groupDecrypt("bob", "alice", m[1], true)
		s.groupDecrypt("bob", "alice", m[2], true)
	})
	for _, gap := range []struct {
		n    int
		want bool
	}{{1999, true}, {2000, true}, {2001, false}, {2002, false}} {
		run(fmt.Sprintf("gap_%d", gap.n), func(s *scenario) {
			share(s, "alice", "bob")
			first := s.groupEncrypt("alice", []byte("before the gap"))
			s.groupAdvance("alice", gap.n-1)
			s.groupDecrypt("bob", "alice", s.groupEncrypt("alice", []byte("after the gap")), gap.want)
			s.groupDecrypt("bob", "alice", first, true)
		})
	}
	run("bad/tampering", func(s *scenario) {
		share(s, "alice", "bob")
		m := s.groupEncrypt("alice", []byte("good"))
		s.groupDecrypt("bob", "alice", append([]byte{0x23}, m[1:]...), false)
		for _, i := range []int{3, 12, -64, -1} {
			s.groupDecrypt("bob", "alice", flip(m, i), false)
		}
		for _, n := range []int{0, 1, 64, 65, len(m) - 1} {
			s.groupDecrypt("bob", "alice", m[:n], false)
		}
		s.groupDecrypt("bob", "alice", m, true)
		s.groupDecrypt("bob", "alice", m, false)
		s.groupDecrypt("bob", "alice", s.groupEncrypt("alice", []byte("still works")), true)
	})
	run("bad/no_key", func(s *scenario) {
		share(s, "alice", "bob")
		m := s.groupEncrypt("alice", []byte("x"))
		s.groupDecrypt("carol", "alice", m, false)
		s.groupDecrypt("bob", "carol", m, false)
		s.groupEncrypt("carol", []byte("x"))
		check(s.out[len(s.out)-1].(M)["err"] != nil, "group encrypt without key must fail")
	})
	run("bad/other_sender_key", func(s *scenario) {
		share(s, "alice", "bob")
		share(s, "carol", "bob")
		s.groupDecrypt("bob", "carol", s.groupEncrypt("alice", []byte("x")), false)
	})
	run("bad/distribution", func(s *scenario) {
		d := s.createKey("alice")
		for _, n := range []int{0, 1, 10, len(d) - 1} {
			s.processKey("bob", "alice", d[:n], false)
		}
		s.processKey("bob", "alice", d, true)
		s.groupDecrypt("bob", "alice", s.groupEncrypt("alice", []byte("works")), true)
	})
}
