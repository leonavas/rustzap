package main

import (
	"bytes"
	"compress/zlib"
	"fmt"
	"strings"

	waBinary "go.mau.fi/whatsmeow/binary"
	"go.mau.fi/whatsmeow/binary/token"
	"go.mau.fi/whatsmeow/types"
)

func init() {
	generators = append(generators,
		generator{"binary", genBinary},
		generator{"binary_large", genBinaryLarge},
	)
}

func roundTrip(a *Area, name string, n waBinary.Node) []byte {
	data := must(waBinary.Marshal(n))
	a.add("encode/"+name, "node_encode", M{"node": nodeJSON(n)}, M{"bytes": hx(data)}, nil)
	decodeCase(a, "decode/"+name, data[1:])
	return data
}

func decodeCase(a *Area, name string, data []byte) {
	node, err := guard(func() (*waBinary.Node, error) { return waBinary.Unmarshal(data) })
	var out M
	if err == nil {
		out = M{"node": nodeJSON(*node)}
	}
	a.add(name, "node_decode", M{"bytes": hx(data)}, out, err)
}

func zlibPack(data []byte, level int) []byte {
	var buf bytes.Buffer
	w := must(zlib.NewWriterLevel(&buf, level))
	must(w.Write(data))
	must(0, w.Close())
	return buf.Bytes()
}

type A = waBinary.Attrs
type N = waBinary.Node

func deepNode(depth int) N {
	n := N{Tag: "leaf", Content: []byte{1}}
	for range depth {
		n = N{Tag: "item", Content: []N{n}}
	}
	return n
}

func genBinary(a *Area) {
	pn := types.NewJID("15550001111", types.DefaultUserServer)
	lid := types.NewJID("100000000000001", types.HiddenUserServer)
	jids := []struct {
		name string
		jid  types.JID
	}{
		{"pn", pn},
		{"pn_device", types.JID{User: "15550001111", Device: 7, Server: types.DefaultUserServer}},
		{"pn_device_99", types.JID{User: "15550001111", Device: 99, Server: types.DefaultUserServer}},
		{"lid", lid},
		{"lid_device", types.JID{User: "100000000000001", Device: 12, Server: types.HiddenUserServer}},
		{"hosted", types.JID{User: "15550001111", Device: 99, Server: types.HostedServer}},
		{"hosted_device_zero", types.JID{User: "15550001111", Server: types.HostedServer}},
		{"hosted_lid", types.JID{User: "100000000000001", Device: 99, Server: types.HostedLIDServer}},
		{"group", types.NewJID("120363000000000001", types.GroupServer)},
		{"group_legacy", types.NewJID("15550001111-1600000000", types.GroupServer)},
		{"status_broadcast", types.StatusBroadcastJID},
		{"broadcast_list", types.NewJID("1600000000", types.BroadcastServer)},
		{"newsletter", types.NewJID("120363000000000002", types.NewsletterServer)},
		{"bot", types.NewJID("800000000000001", types.BotServer)},
		{"legacy_user", types.NewJID("15550001111", types.LegacyUserServer)},
		{"call", types.NewJID("0123456789ABCDEF", "call")},
		{"server_only", types.ServerJID},
		{"group_server_only", types.GroupServerJID},
		{"messenger", types.JID{User: "200000000000001", Device: 258, Server: types.MessengerServer}},
		{"interop", types.JID{User: "3-300000000000001", Device: 2, Integrator: 513, Server: types.InteropServer}},
	}
	for _, j := range jids {
		roundTrip(a, "jid_attr/"+j.name, N{Tag: "message", Attrs: A{"from": j.jid}})
	}
	roundTrip(a, "jid_content", N{Tag: "participant", Content: pn})
	a.add("encode/jid_raw_agent_ignored", "node_encode",
		M{"node": nodeJSON(N{Tag: "to", Attrs: A{"jid": types.JID{User: "15550001111", RawAgent: 3, Device: 4, Server: types.DefaultUserServer}}})},
		M{"bytes": hx(must(waBinary.Marshal(N{Tag: "to", Attrs: A{"jid": types.JID{User: "15550001111", RawAgent: 3, Device: 4, Server: types.DefaultUserServer}}})))}, nil)

	roundTrip(a, "tag_only", N{Tag: "iq"})
	roundTrip(a, "tag_raw", N{Tag: "parity-tag"})
	roundTrip(a, "tag_nibble", N{Tag: "987654321"})
	a.add("encode/tag_zero", "node_encode", M{"node": nodeJSON(N{Tag: "0"})}, M{"bytes": hx(must(waBinary.Marshal(N{Tag: "0"})))}, nil)
	roundTrip(a, "content_empty_bytes", N{Tag: "enc", Content: []byte{}})
	roundTrip(a, "content_empty_nodes", N{Tag: "list", Content: []N{}})
	roundTrip(a, "content_string_token", N{Tag: "status", Content: "available"})
	roundTrip(a, "content_string_double_token", N{Tag: "status", Content: token.DoubleByteTokens[2][10]})
	roundTrip(a, "content_string_raw", N{Tag: "status", Content: "invented text"})
	roundTrip(a, "content_string_utf8", N{Tag: "status", Content: "ação 日本 🎈"})
	roundTrip(a, "content_string_nibble", N{Tag: "status", Content: "12-34.5"})
	roundTrip(a, "content_string_hex", N{Tag: "status", Content: "3EB0C0FFEE"})
	roundTrip(a, "content_string_empty", N{Tag: "status", Content: ""})
	roundTrip(a, "attrs_types", N{Tag: "parity", Attrs: A{
		"bool_f": false, "bool_t": true, "int": -42, "int64": int64(1600000000123), "uint32": uint32(4294967295),
		"uint64": uint64(18446744073709551615), "zero": 0,
	}})
	roundTrip(a, "attrs_skip_empty", N{Tag: "parity", Attrs: A{"a": "", "b": nil, "c": "x"}})
	roundTrip(a, "attrs_all_empty", N{Tag: "parity", Attrs: A{"a": ""}, Content: []byte{1}})

	for _, n := range []int{1, 2, 3, 126, 127, 128, 129, 255, 256, 257} {
		roundTrip(a, fmt.Sprintf("packed/nibble_%d", n), N{Tag: "parity", Content: strings.Repeat("1234567890-.", 30)[:n]})
		roundTrip(a, fmt.Sprintf("packed/hex_%d", n), N{Tag: "parity", Content: ("F" + strings.Repeat("0123456789ABCDEF", 30))[:n]})
	}
	roundTrip(a, "packed/lower_hex_is_raw", N{Tag: "parity", Content: "deadbeef"})
	roundTrip(a, "packed/hex_with_dash_is_raw", N{Tag: "parity", Content: "AB-CD"})
	roundTrip(a, "packed/colon_is_raw", N{Tag: "parity", Content: "12:34"})
	for _, n := range []int{1, 255, 256, 4095, 65535, 65536} {
		roundTrip(a, fmt.Sprintf("binary/len_%d", n), N{Tag: "enc", Content: seed("binary", n)})
	}
	for _, n := range []int{1, 2, 255, 256, 1000} {
		nodes := make([]N, n)
		for i := range nodes {
			nodes[i] = N{Tag: "item", Attrs: A{"index": i}}
		}
		roundTrip(a, fmt.Sprintf("list/len_%d", n), N{Tag: "list", Content: nodes})
	}
	many := A{}
	for i := range 200 {
		many[fmt.Sprintf("k%03d", i)] = fmt.Sprintf("v%d", i)
	}
	roundTrip(a, "attrs_200", N{Tag: "parity", Attrs: many, Content: []byte{0xff}})
	roundTrip(a, "nested_depth_60", deepNode(60))

	message := N{Tag: "message", Attrs: A{"id": "3EB0AABBCCDDEEFF0011", "to": pn, "type": "text"}, Content: []N{
		{Tag: "participants", Content: []N{
			{Tag: "to", Attrs: A{"jid": pn}, Content: []N{{Tag: "enc", Attrs: A{"type": "pkmsg", "v": "2"}, Content: seed("enc1", 180)}}},
			{Tag: "to", Attrs: A{"jid": jids[4].jid}, Content: []N{{Tag: "enc", Attrs: A{"type": "msg", "v": "2"}, Content: seed("enc2", 90)}}},
		}},
		{Tag: "device-identity", Content: seed("identity", 150)},
	}}
	full := roundTrip(a, "message", message)

	for i, tok := range token.SingleByteTokens {
		if tok != "" {
			roundTrip(a, fmt.Sprintf("token/single_%03d", i), N{Tag: tok})
		}
	}
	for d, dict := range token.DoubleByteTokens {
		nodes := make([]N, len(dict))
		var direct []byte
		direct = append(direct, token.List8, 2, 3, token.List16, byte(len(dict)>>8), byte(len(dict)))
		for i, tok := range dict {
			nodes[i] = N{Tag: tok}
			direct = append(direct, token.List8, 1, byte(token.Dictionary0+d), byte(i))
		}
		root := N{Tag: token.SingleByteTokens[3], Content: nodes}
		a.add(fmt.Sprintf("encode/token/dictionary_%d", d), "node_encode", M{"node": nodeJSON(root)}, M{"bytes": hx(must(waBinary.Marshal(root)))}, nil)
		decodeCase(a, fmt.Sprintf("decode/token/dictionary_%d", d), direct)
	}

	body := full[1:]
	for _, i := range []int{0, 1, 2, 3, 5, 10, 40, len(body) - 1} {
		decodeCase(a, fmt.Sprintf("decode/bad/truncated_%d", i), body[:i])
		a.wantErr(fmt.Sprintf("decode/bad/truncated_%d", i))
	}
	iq := byte(must(waBinary.Marshal(N{Tag: "iq"}))[3])
	bad := []struct {
		name string
		data []byte
	}{
		{"leftover", append(clone(body), 0)},
		{"list_empty", []byte{token.ListEmpty}},
		{"list8_size_zero", []byte{token.List8, 0, iq}},
		{"tag_not_list", []byte{iq, iq}},
		{"tag_list_empty", []byte{token.List8, 1, token.ListEmpty}},
		{"tag_empty_string", []byte{token.List8, 1, token.Binary8, 0}},
		{"attr_key_nil", []byte{token.List8, 3, iq, token.ListEmpty, iq}},
		{"attr_value_missing", []byte{token.List8, 3, iq, iq}},
		{"unknown_token_240", []byte{token.List8, 1, 240}},
		{"unknown_token_244", []byte{token.List8, 1, 244}},
		{"nibble_invalid_13", []byte{token.List8, 2, iq, token.Nibble8, 1, 0xD1}},
		{"nibble_invalid_14", []byte{token.List8, 2, iq, token.Nibble8, 1, 0x1E}},
		{"binary8_short", []byte{token.List8, 2, iq, token.Binary8, 5, 1, 2}},
		{"binary20_short", []byte{token.List8, 2, iq, token.Binary20, 0x0f, 0xff, 0xff, 1}},
		{"binary32_short", []byte{token.List8, 2, iq, token.Binary32, 0x7f, 0xff, 0xff, 0xff, 1}},
		{"list16_short", []byte{token.List8, 2, iq, token.List16, 0xff, 0xff, token.List8, 1, iq}},
		{"jid_pair_no_server", []byte{token.List8, 2, iq, token.JIDPair, token.ListEmpty, token.ListEmpty}},
		{"ad_jid_no_user", []byte{token.List8, 2, iq, token.ADJID, 0, 1, token.ListEmpty}},
		{"fb_jid_wrong_server", []byte{token.List8, 2, iq, token.FBJID, token.Nibble8, 1, 0x12, 0, 1, token.Binary8, 3, 'a', 'b', 'c'}},
		{"interop_jid_wrong_server", []byte{token.List8, 2, iq, token.InteropJID, token.Nibble8, 1, 0x12, 0, 1, 0, 1, token.Binary8, 3, 'a', 'b', 'c'}},
	}
	for _, b := range bad {
		decodeCase(a, "decode/bad/"+b.name, b.data)
		a.wantErr("decode/bad/" + b.name)
	}
	lenient := []struct {
		name string
		data []byte
	}{
		{"double_token_last", []byte{token.List8, 1, token.Dictionary3, 255}},
		{"list16_header", []byte{token.List16, 0, 1, iq}},
		{"nibble_colon", []byte{token.List8, 2, iq, token.Nibble8, 2, 0x12, 0xC3}},
		{"nibble_zero_length", []byte{token.List8, 2, iq, token.Nibble8, 0}},
		{"binary20_small", []byte{token.List8, 2, iq, token.Binary20, 0, 0, 2, 7, 8}},
		{"binary20_high_bits_ignored", []byte{token.List8, 2, iq, token.Binary20, 0xf0, 0, 2, 7, 8}},
		{"binary32_small", []byte{token.List8, 2, iq, token.Binary32, 0, 0, 0, 2, 7, 8}},
		{"attr_value_nil", []byte{token.List8, 3, iq, token.Binary8, 1, 'a', token.ListEmpty}},
		{"attr_duplicate_last_wins", []byte{token.List8, 5, iq, token.Binary8, 1, 'a', token.Nibble8, 1, 0x11, token.Binary8, 1, 'a', token.Nibble8, 1, 0x22}},
		{"content_list_empty", []byte{token.List8, 2, iq, token.ListEmpty}},
		{"content_list8_zero", []byte{token.List8, 2, iq, token.List8, 0}},
		{"ad_jid_agent_5", []byte{token.List8, 2, iq, token.ADJID, 5, 1, token.Nibble8, 2, 0x12, 0x34}},
		{"ad_jid_agent_1_device_0", []byte{token.List8, 2, iq, token.ADJID, 1, 0, token.Nibble8, 2, 0x12, 0x34}},
	}
	for _, l := range lenient {
		decodeCase(a, "decode/lenient/"+l.name, l.data)
		check(a.cases[len(a.cases)-1].Err == "", "lenient case failed: "+l.name)
	}

	packed := zlibPack(body, zlib.DefaultCompression)
	stored := zlibPack(body, zlib.NoCompression)
	repetitive := bytes.Repeat([]byte("parity block "), 3000)
	frames := []struct {
		name string
		data []byte
		fail bool
	}{
		{"plain", append([]byte{0}, body...), false},
		{"plain_flag_1", append([]byte{1}, body...), false},
		{"plain_flag_only", []byte{0}, false},
		{"zlib", append([]byte{2}, packed...), false},
		{"zlib_flag_3", append([]byte{3}, packed...), false},
		{"zlib_stored", append([]byte{2}, stored...), false},
		{"zlib_repetitive", append([]byte{2}, zlibPack(repetitive, zlib.BestCompression)...), false},
		{"zlib_trailing_garbage", append(append([]byte{2}, packed...), 1, 2, 3), false},
		{"empty", []byte{}, true},
		{"zlib_no_data", []byte{2}, true},
		{"zlib_bad_header", append([]byte{2}, flip(packed, 0)...), true},
		{"zlib_bad_checksum", append([]byte{2}, flip(packed, -1)...), true},
		{"zlib_truncated", append([]byte{2}, packed[:len(packed)-10]...), true},
	}
	for _, f := range frames {
		out, err := guard(func() ([]byte, error) { return waBinary.Unpack(clone(f.data)) })
		a.add("unpack/"+f.name, "frame_unpack", M{"frame": hx(f.data)}, M{"bytes": hx(out)}, err)
		check((err != nil) == f.fail, "unexpected unpack result: "+f.name)
	}

	for _, j := range jids {
		a.add("jid/string/"+j.name, "jid_string", M{"jid": jidJSON(j.jid)}, M{
			"string": j.jid.String(), "ad_string": j.jid.ADString(), "signal_address": j.jid.SignalAddress().String(),
			"non_ad": j.jid.ToNonAD().String(), "is_bot": j.jid.IsBot(), "is_broadcast_list": j.jid.IsBroadcastList(),
		}, nil)
	}
	for _, s := range []struct{ name, in string }{
		{"user", "15550001111@s.whatsapp.net"}, {"user_device", "15550001111:7@s.whatsapp.net"},
		{"user_agent_device", "15550001111.1:7@s.whatsapp.net"}, {"user_agent", "15550001111.1@s.whatsapp.net"},
		{"lid_device", "100000000000001:12@lid"}, {"group", "120363000000000001@g.us"},
		{"server_only", "s.whatsapp.net"}, {"empty", ""}, {"empty_user", "@g.us"}, {"extra_at", "a@b@c"},
		{"device_wraps_u16", "1:65537@lid"}, {"agent_wraps_u8", "1.257:0@lid"},
		{"two_dots", "1.2.3@lid"}, {"two_colons", "1:2:3@lid"}, {"agent_two_colons", "1.2:3:4@lid"},
		{"device_not_number", "1:x@lid"}, {"agent_not_number", "1.x@lid"}, {"agent_device_not_number", "1.0:x@lid"},
	} {
		jid, err := types.ParseJID(s.in)
		a.add("jid/parse/"+s.name, "jid_parse", M{"string": s.in}, M{"jid": jidJSON(jid), "string": jid.String()}, err)
	}
}

func genBinaryLarge(a *Area) {
	for i, name := range []string{"binary20_max", "binary32_min"} {
		size := 1<<20 - 1 + i
		n := N{Tag: "enc", Content: seed("large", size)}
		a.add("encode/"+name, "node_encode", M{"node": nodeJSON(n)}, M{"bytes": hx(must(waBinary.Marshal(n)))}, nil)
	}
}
