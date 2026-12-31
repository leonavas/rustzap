package main

import (
	"context"
	"encoding/base64"
	"fmt"

	"google.golang.org/protobuf/proto"

	"go.mau.fi/whatsmeow"
	waBinary "go.mau.fi/whatsmeow/binary"
	"go.mau.fi/whatsmeow/proto/waAdv"
	"go.mau.fi/whatsmeow/proto/waCompanionReg"
	"go.mau.fi/whatsmeow/proto/waWa6"
	"go.mau.fi/whatsmeow/store"
	"go.mau.fi/whatsmeow/types"
	"go.mau.fi/whatsmeow/util/keys"
)

func init() { generators = append(generators, generator{"pairing", genPairing}) }

func genPayloads(a *Area) {
	baseProps := proto.Clone(store.DeviceProps).(*waCompanionReg.DeviceProps)
	basePayload := proto.Clone(store.BaseClientPayload).(*waWa6.ClientPayload)
	defer func() {
		store.DeviceProps, store.BaseClientPayload = baseProps, basePayload
	}()
	emit := func(name string, custom func()) {
		store.DeviceProps = proto.Clone(baseProps).(*waCompanionReg.DeviceProps)
		store.BaseClientPayload = proto.Clone(basePayload).(*waWa6.ClientPayload)
		custom()
		version := store.GetWAVersion()
		common := M{
			"wa_version":            []uint32{version[0], version[1], version[2]},
			"os_name":               store.DeviceProps.GetOs(),
			"os_version":            []uint32{store.DeviceProps.Version.GetPrimary(), store.DeviceProps.Version.GetSecondary(), store.DeviceProps.Version.GetTertiary()},
			"user_agent_os_version": store.BaseClientPayload.UserAgent.GetOsVersion(),
			"platform_type":         int(store.DeviceProps.GetPlatformType()),
			"require_full_sync":     store.DeviceProps.GetRequireFullSync(),
		}
		dev, _ := newDevice("alice", nil, types.EmptyJID)
		in := M{
			"registration_id": dev.RegistrationID, "identity_public": hx(dev.IdentityKey.Pub[:]),
			"signed_prekey_id": dev.SignedPreKey.KeyID, "signed_prekey_public": hx(dev.SignedPreKey.Pub[:]),
			"signed_prekey_signature": hx(dev.SignedPreKey.Signature[:]),
		}
		for k, v := range common {
			in[k] = v
		}
		hash := version.Hash()
		a.add("payload/register/"+name, "client_payload_register", in, M{
			"payload": hx(pb(dev.GetClientPayload())), "device_props": hx(pb(store.DeviceProps)), "build_hash": hx(hash[:]),
		}, nil)
		for _, j := range []struct {
			name string
			jid  types.JID
		}{
			{"device_7", types.JID{User: "15550001111", Device: 7, Server: types.DefaultUserServer}},
			{"device_0", types.JID{User: "15550001111", Server: types.DefaultUserServer}},
		} {
			dev, _ = newDevice("alice", &j.jid, types.EmptyJID)
			in = M{"jid": jidJSON(j.jid)}
			for k, v := range common {
				in[k] = v
			}
			a.add("payload/login/"+name+"_"+j.name, "client_payload_login", in, M{"payload": hx(pb(dev.GetClientPayload()))}, nil)
		}
	}
	emit("default", func() {})
	emit("desktop_app", func() {
		store.SetOSInfo("ParityOS", [3]uint32{0, 1, 0})
		store.DeviceProps.PlatformType = waCompanionReg.DeviceProps_DESKTOP.Enum()
	})
	emit("full_sync", func() {
		store.SetOSInfo("ParityOS", [3]uint32{10, 200, 3000})
		store.DeviceProps.PlatformType = waCompanionReg.DeviceProps_CHROME.Enum()
		store.DeviceProps.RequireFullSync = new(true)
	})
}

type advSpec struct {
	label                   string
	accountType             waAdv.ADVEncryptionType
	deviceType              waAdv.ADVEncryptionType
	badHMAC, badSignature   bool
	wrongPrefix, shortSig   bool
	rawContainer            []byte
	rawDetails, rawDetails2 []byte
}

func (s advSpec) build(identityPub, advSecret []byte) (container, details []byte, account *keys.KeyPair) {
	account = keyPair("primary-identity")
	inner := pb(&waAdv.ADVDeviceIdentity{
		RawID: proto.Uint32(123456789), Timestamp: proto.Uint64(1700000000), KeyIndex: proto.Uint32(3),
		AccountType: s.accountType.Enum(), DeviceType: s.deviceType.Enum(),
	})
	if s.rawDetails2 != nil {
		inner = s.rawDetails2
	}
	prefix := whatsmeow.AdvAccountSignaturePrefix
	if (s.deviceType == waAdv.ADVEncryptionType_HOSTED) != s.wrongPrefix {
		prefix = whatsmeow.AdvHostedAccountSignaturePrefix
	}
	sig := sign(account, cat(prefix, inner, identityPub))
	if s.badSignature {
		sig = flip(sig, 0)
	}
	if s.shortSig {
		sig = sig[:63]
	}
	details = pb(&waAdv.ADVSignedDeviceIdentity{Details: inner, AccountSignatureKey: account.Pub[:], AccountSignature: sig})
	if s.rawDetails != nil {
		details = s.rawDetails
	}
	macInput := details
	if s.accountType == waAdv.ADVEncryptionType_HOSTED {
		macInput = cat(whatsmeow.AdvHostedAccountSignaturePrefix, details)
	}
	mac := hmacSum(advSecret, macInput)
	if s.badHMAC {
		mac = flip(mac, 0)
	}
	container = pb(&waAdv.ADVSignedDeviceIdentityHMAC{Details: details, HMAC: mac, AccountType: s.accountType.Enum()})
	if s.rawContainer != nil {
		container = s.rawContainer
	}
	return
}

func genPairing(a *Area) {
	ctx := context.Background()
	genPayloads(a)

	dev, _ := newDevice("alice", nil, types.EmptyJID)
	cli := newClient(dev)
	for _, t := range []struct{ name, ref, client string }{
		{"chrome", "2@inventedRef/abc+def==,xyz", "1"}, {"other_web", "2@short", "9"}, {"desktop", "2@short", "7"}, {"empty_ref", "", "0"},
	} {
		a.add("qr/"+t.name, "qr_data", M{
			"ref": t.ref, "noise_public": hx(dev.NoiseKey.Pub[:]), "identity_public": hx(dev.IdentityKey.Pub[:]),
			"adv_secret": hx(dev.AdvSecretKey), "client_type": t.client,
		}, M{"text": cli.DangerousInternals().MakeQRData([]byte(t.ref), whatsmeow.PairClientType(t.client))}, nil)
	}

	pair := func(name string, spec advSpec, jid, lid types.JID, wantErr bool) {
		dev, mem := newDevice("alice", nil, types.EmptyJID)
		cli := newClient(dev)
		server := newServer()
		cleanup, err := connect(cli, keyPair("client-ephemeral"), server)
		must(0, err)
		defer cleanup()
		container, _, account := spec.build(dev.IdentityKey.Pub[:], dev.AdvSecretKey)
		in := M{
			"device_identity": hx(container), "request_id": "parity-1", "business_name": "Invented Shop", "platform": "smba",
			"jid": jidJSON(jid), "lid": jidJSON(lid), "adv_secret": hx(dev.AdvSecretKey), "identity_private": hx(dev.IdentityKey.Priv[:]),
		}
		random := withRandom("pair:"+name, func() {
			err = cli.DangerousInternals().HandlePair(ctx, container, "parity-1", "Invented Shop", "smba", jid, lid)
		})
		out := M{"reply": nodeJSON(server.recvNode())}
		if err == nil {
			in["signature_random"] = hx(random[:64])
			key := mem.identities[types.JID{User: lid.User, Server: lid.Server}.SignalAddress().String()]
			check(key == *account.Pub, "main identity not stored")
			out["account"] = M{
				"details": hx(dev.Account.Details), "account_signature_key": hx(dev.Account.AccountSignatureKey),
				"account_signature": hx(dev.Account.AccountSignature), "device_signature": hx(dev.Account.DeviceSignature),
			}
			out["main_identity"] = M{"address": types.JID{User: lid.User, Server: lid.Server}.SignalAddress().String(), "key": hx(key[:])}
		}
		a.add("pair_success/"+name, "pair_success", in, out, err)
		check((err != nil) == wantErr, fmt.Sprintf("pair %s: %v", name, err))
	}
	pn := types.JID{User: "15550001111", Device: 7, Server: types.DefaultUserServer}
	lid := types.JID{User: "100000000000001", Device: 7, Server: types.HiddenUserServer}
	hosted := waAdv.ADVEncryptionType_HOSTED
	pair("e2ee", advSpec{}, pn, lid, false)
	pair("hosted_account", advSpec{accountType: hosted}, pn, lid, false)
	pair("hosted_account_and_device", advSpec{accountType: hosted, deviceType: hosted}, pn, lid, false)
	pair("bad/hmac", advSpec{badHMAC: true}, pn, lid, true)
	pair("bad/account_signature", advSpec{badSignature: true}, pn, lid, true)
	pair("bad/account_signature_length", advSpec{shortSig: true}, pn, lid, true)
	pair("bad/signature_prefix", advSpec{wrongPrefix: true}, pn, lid, true)
	pair("bad/container_protobuf", advSpec{rawContainer: []byte{0x0a, 0x7f, 1}}, pn, lid, true)
	pair("bad/signed_identity_protobuf", advSpec{rawDetails: []byte{0x0a, 0x7f, 1}}, pn, lid, true)
	pair("bad/details_protobuf", advSpec{rawDetails2: []byte{0x0a, 0x7f, 1}}, pn, lid, true)
	pair("bad/container_empty", advSpec{rawContainer: []byte{}}, pn, lid, true)

	for _, h := range []bool{false, true} {
		spec := advSpec{}
		if h {
			spec.deviceType = hosted
		}
		_, details, _ := spec.build(dev.IdentityKey.Pub[:], dev.AdvSecretKey)
		var id waAdv.ADVSignedDeviceIdentity
		must(0, proto.Unmarshal(details, &id))
		base := M{"details": hx(id.Details), "account_signature_key": hx(id.AccountSignatureKey), "account_signature": hx(id.AccountSignature), "hosted": h}
		in := M{"identity_public": hx(dev.IdentityKey.Pub[:])}
		for k, v := range base {
			in[k] = v
		}
		check(whatsmeow.ParityVerifyAccountSignature(&id, dev.IdentityKey, h), "account signature")
		a.add(fmt.Sprintf("adv/account_signature/hosted_%v", h), "adv_verify_account", in, M{"valid": true}, nil)
		other := keyPair("other-identity")
		check(!whatsmeow.ParityVerifyAccountSignature(&id, other, h), "account signature with other identity")
		bad := M{"identity_public": hx(other.Pub[:])}
		for k, v := range base {
			bad[k] = v
		}
		a.add(fmt.Sprintf("adv/account_signature/other_identity_hosted_%v", h), "adv_verify_account", bad, nil, fmt.Errorf("signature rejected"))
		var sig []byte
		random := withRandom(fmt.Sprintf("adv-device-%v", h), func() { sig = whatsmeow.ParityGenerateDeviceSignature(&id, dev.IdentityKey) })
		a.add(fmt.Sprintf("adv/device_signature/hosted_%v", h), "adv_sign_device", M{
			"details": hx(id.Details), "account_signature_key": hx(id.AccountSignatureKey), "identity_private": hx(dev.IdentityKey.Priv[:]), "random": hx(random),
		}, M{"signature": hx(sig)}, nil)
	}

	genPhoneCode(a)
}

func childBytes(n waBinary.Node, tags ...string) []byte {
	return n.GetChildByTag(tags...).Content.([]byte)
}

func genPhoneCode(a *Area) {
	ctx := context.Background()
	for i := range 4 {
		var priv, wrapped []byte
		var code string
		random := withRandom(fmt.Sprintf("link-code-%d", i), func() { priv, wrapped, code = whatsmeow.ParityCompanionEphemeral() })
		check(len(random) == 85, "unexpected link code randomness")
		a.add(fmt.Sprintf("phone_code/ephemeral/%d", i), "phone_code_ephemeral", M{
			"private_random": hx(random[:32]), "salt": hx(random[32:64]), "iv": hx(random[64:80]), "code_random": hx(random[80:85]),
		}, M{"private": hx(priv), "code": code, "wrapped_public": hx(wrapped)}, nil)
	}

	flow := func(name string, edit func(*waBinary.Node), wantErr bool) {
		dev, _ := newDevice("alice", nil, types.EmptyJID)
		cli := newClient(dev)
		server := newServer()
		cleanup, err := connect(cli, keyPair("client-ephemeral"), server)
		must(0, err)
		defer cleanup()
		type result struct {
			code string
			err  error
		}
		done := make(chan result, 1)
		ref := []byte("2@inventedPairingRef")
		var helloNode waBinary.Node
		var res result
		random := withRandom("phone-flow", func() {
			go func() {
				code, err := cli.PairPhone(ctx, "+1 (555) 000-1111", true, whatsmeow.PairClientChrome, "Chrome (Linux)")
				done <- result{code, err}
			}()
			iq := server.recvNode()
			helloNode = iq.GetChildByTag("link_code_companion_reg")
			server.sendNode(waBinary.Node{Tag: "iq", Attrs: waBinary.Attrs{"from": types.ServerJID, "id": iq.Attrs["id"], "type": "result"}, Content: []waBinary.Node{{
				Tag: "link_code_companion_reg", Content: []waBinary.Node{{Tag: "link_code_pairing_ref", Content: ref}},
			}}})
			res = <-done
		})
		must(0, res.err)
		start := M{
			"phone": "+1 (555) 000-1111", "show_push_notification": true, "client_type": "1", "display_name": "Chrome (Linux)",
			"noise_public": hx(dev.NoiseKey.Pub[:]), "private_random": hx(random[:32]), "salt": hx(random[32:64]), "iv": hx(random[64:80]), "code_random": hx(random[80:85]),
		}
		if name == "complete" {
			a.add("phone_code/start", "phone_code_start", start, M{"display_code": res.code, "node": nodeJSON(helloNode)}, nil)
		}

		primaryEph, primaryID := keyPair("primary-ephemeral"), keyPair("primary-identity")
		code := res.code[:4] + res.code[5:]
		salt, iv := seed("primary-salt", 32), seed("primary-iv", 16)
		wrapped := cat(salt, iv, linkCrypt(code, salt, iv, primaryEph.Pub[:]))
		notif := waBinary.Node{Tag: "notification", Attrs: waBinary.Attrs{"type": "link_code_companion_reg"}, Content: []waBinary.Node{{
			Tag: "link_code_companion_reg", Attrs: waBinary.Attrs{"stage": "primary_hello"}, Content: []waBinary.Node{
				{Tag: "link_code_pairing_ref", Content: ref},
				{Tag: "link_code_pairing_wrapped_primary_ephemeral_pub", Content: wrapped},
				{Tag: "primary_identity_pub", Content: primaryID.Pub[:]},
			},
		}}}
		edit(&notif)
		oldSecret := clone(dev.AdvSecretKey)
		var finish waBinary.Node
		finishRandom := withRandom("phone-finish", func() {
			errs := make(chan error, 1)
			go func() { errs <- cli.DangerousInternals().HandleCodePairNotification(ctx, &notif) }()
			if !wantErr {
				iq := server.recvNode()
				finish = iq.GetChildByTag("link_code_companion_reg")
				server.sendNode(waBinary.Node{Tag: "iq", Attrs: waBinary.Attrs{"from": types.ServerJID, "id": iq.Attrs["id"], "type": "result"}})
			}
			err = <-errs
		})
		if len(finishRandom) < 76 {
			finishRandom = seed("rand:phone-finish", 76)
		}
		in := M{
			"notification": nodeJSON(notif), "jid": jidJSON(types.NewJID("15550001111", types.DefaultUserServer)), "code": code, "pairing_ref": string(ref),
			"ephemeral_private": hx(clampedPrivate(random[:32])), "identity_private": hx(dev.IdentityKey.Priv[:]),
			"adv_random": hx(finishRandom[:32]), "bundle_salt": hx(finishRandom[32:64]), "bundle_nonce": hx(finishRandom[64:76]),
		}
		out := M{}
		if err == nil {
			check(hx(oldSecret) != hx(dev.AdvSecretKey), "adv secret not changed")
			out = M{"adv_secret": hx(dev.AdvSecretKey), "adv_secret_base64": base64.StdEncoding.EncodeToString(dev.AdvSecretKey), "node": nodeJSON(finish)}
		}
		a.add("phone_code/finish/"+name, "phone_code_finish", in, out, err)
		check((err != nil) == wantErr, fmt.Sprintf("phone code %s: %v", name, err))
	}
	reg := func(n *waBinary.Node) []waBinary.Node { return n.GetChildren()[0].GetChildren() }
	flow("complete", func(*waBinary.Node) {}, false)
	flow("bad/ref_mismatch", func(n *waBinary.Node) { reg(n)[0].Content = []byte("2@other") }, true)
	flow("bad/wrapped_key_short", func(n *waBinary.Node) { reg(n)[1].Content = reg(n)[1].Content.([]byte)[:79] }, true)
	flow("bad/missing_wrapped_key", func(n *waBinary.Node) { reg(n)[1].Tag = "other" }, true)
	flow("bad/missing_identity", func(n *waBinary.Node) { reg(n)[2].Tag = "other" }, true)
	flow("bad/identity_zero", func(n *waBinary.Node) { reg(n)[2].Content = make([]byte, 32) }, true)
	flow("bad/identity_short", func(n *waBinary.Node) { reg(n)[2].Content = make([]byte, 31) }, true)
	flow("bad/missing_registration", func(n *waBinary.Node) { n.Content = nil }, true)

	dev, _ := newDevice("alice", nil, types.EmptyJID)
	for _, p := range []struct{ name, phone string }{{"too_short", "+123456"}, {"national", "0555000111"}} {
		_, err := newClient(dev).PairPhone(ctx, p.phone, true, whatsmeow.PairClientChrome, "Chrome (Linux)")
		a.add("phone_code/start/bad/"+p.name, "phone_code_start", M{"phone": p.phone}, nil, err)
		a.wantErr("phone_code/start/bad/" + p.name)
	}
}
