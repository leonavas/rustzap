package main

import (
	"bytes"
	"compress/zlib"
	"fmt"
	"os"
	"path/filepath"

	"google.golang.org/protobuf/proto"

	"go.mau.fi/whatsmeow"
	"go.mau.fi/whatsmeow/appstate"
	waBinary "go.mau.fi/whatsmeow/binary"
	"go.mau.fi/whatsmeow/proto/waCommon"
	"go.mau.fi/whatsmeow/proto/waE2E"
	"go.mau.fi/whatsmeow/proto/waHistorySync"
	"go.mau.fi/whatsmeow/proto/waSyncAction"
	"go.mau.fi/whatsmeow/proto/waWeb"
	"go.mau.fi/whatsmeow/socket"
	"go.mau.fi/whatsmeow/types"
	"go.mau.fi/whatsmeow/util/cbcutil"
	"go.mau.fi/whatsmeow/util/gcmutil"
)

func smallNode() waBinary.Node {
	group := types.NewJID("120363000000000001", types.GroupServer)
	return waBinary.Node{Tag: "message", Attrs: waBinary.Attrs{
		"from": group, "id": "3EB0AABBCCDDEEFF0011", "notify": "Invented Person", "participant": types.JID{User: "100000000000001", Device: 7, Server: types.HiddenUserServer},
		"t": "1700000000", "type": "text", "addressing_mode": "lid",
	}, Content: []waBinary.Node{{Tag: "enc", Attrs: waBinary.Attrs{"type": "skmsg", "v": "2"}, Content: seed("bench-enc", 200)}}}
}

func largeNode() waBinary.Node {
	users := make([]waBinary.Node, 14979)
	for i := range users {
		number := fmt.Sprintf("1555%07d", i)
		devices := make([]waBinary.Node, 4)
		for d := range devices {
			devices[d] = waBinary.Node{Tag: "device", Attrs: waBinary.Attrs{"id": fmt.Sprint(d * 11), "key-index": fmt.Sprint(d)}}
		}
		users[i] = waBinary.Node{Tag: "user", Attrs: waBinary.Attrs{"jid": types.NewJID(number, types.DefaultUserServer), "lid": types.NewJID("1000"+number, types.HiddenUserServer)}, Content: []waBinary.Node{
			{Tag: "devices", Content: []waBinary.Node{{Tag: "device-list", Content: devices}}},
		}}
	}
	return waBinary.Node{Tag: "iq", Attrs: waBinary.Attrs{"from": types.ServerJID, "id": "1.2-3", "type": "result"}, Content: []waBinary.Node{
		{Tag: "usync", Attrs: waBinary.Attrs{"mode": "query"}, Content: []waBinary.Node{{Tag: "list", Content: users}}},
	}}
}

func historySync() *waHistorySync.HistorySync {
	h := &waHistorySync.HistorySync{SyncType: waHistorySync.HistorySync_RECENT.Enum(), ChunkOrder: proto.Uint32(1), Progress: proto.Uint32(50)}
	for c := range 60 {
		chat := fmt.Sprintf("1555%07d@s.whatsapp.net", c)
		if c%3 == 0 {
			chat = fmt.Sprintf("1203630000%08d@g.us", c)
		}
		conv := &waHistorySync.Conversation{ID: &chat, Name: proto.String(fmt.Sprintf("Invented Chat %d", c)), UnreadCount: proto.Uint32(uint32(c)), ConversationTimestamp: proto.Uint64(1700000000 + uint64(c))}
		for i := range 100 {
			label := fmt.Sprintf("history-%d-%d", c, i)
			msg := &waE2E.Message{MessageContextInfo: &waE2E.MessageContextInfo{MessageSecret: seed(label, 32)}}
			switch i % 5 {
			case 0, 1, 2:
				msg.Conversation = proto.String(fmt.Sprintf("invented message number %d in chat %d, with some usual text length", i, c))
			case 3:
				msg.ExtendedTextMessage = &waE2E.ExtendedTextMessage{Text: proto.String("an invented reply"), ContextInfo: &waE2E.ContextInfo{
					StanzaID: proto.String(fmt.Sprintf("3EB0%016X", i)), Participant: proto.String("15550000001@s.whatsapp.net"), QuotedMessage: &waE2E.Message{Conversation: proto.String("the invented original")},
				}}
			case 4:
				msg.ImageMessage = &waE2E.ImageMessage{
					Mimetype: proto.String("image/jpeg"), Caption: proto.String("invented caption"), MediaKey: seed(label+"k", 32), FileSHA256: seed(label+"h", 32), FileEncSHA256: seed(label+"e", 32),
					FileLength: proto.Uint64(123456), Height: proto.Uint32(1280), Width: proto.Uint32(960), DirectPath: proto.String("/v/t62.7118-24/invented_path?ccb=11-4&oh=01"), JPEGThumbnail: seed(label+"t", 900),
				}
			}
			conv.Messages = append(conv.Messages, &waHistorySync.HistorySyncMsg{MsgOrderID: proto.Uint64(uint64(i)), Message: &waWeb.WebMessageInfo{
				Key:     &waCommon.MessageKey{RemoteJID: &chat, FromMe: proto.Bool(i%2 == 0), ID: proto.String(fmt.Sprintf("3EB0%016X", c*1000+i))},
				Message: msg, MessageTimestamp: proto.Uint64(1700000000 + uint64(i)), Status: waWeb.WebMessageInfo_READ.Enum(), PushName: proto.String("Invented"),
			}})
		}
		h.Conversations = append(h.Conversations, conv)
	}
	for i := range 1000 {
		h.Pushnames = append(h.Pushnames, &waHistorySync.Pushname{ID: proto.String(fmt.Sprintf("1555%07d@s.whatsapp.net", i)), Pushname: proto.String(fmt.Sprintf("Invented Person %d", i))})
	}
	return h
}

func writeBenchData(dir string) {
	must(0, os.MkdirAll(dir, 0o755))
	write := func(name string, data []byte) {
		must(0, os.WriteFile(filepath.Join(dir, name), data, 0o644))
		fmt.Printf("%-26s %d bytes\n", name, len(data))
	}
	frameKey := seed("bench-frame", 32)
	aead := must(gcmutil.Prepare(frameKey))
	for name, n := range map[string]waBinary.Node{"node_small": smallNode(), "node_1m": largeNode()} {
		data := must(waBinary.Marshal(n))
		write(name+".bin", data)
		write(name+".frame.bin", aead.Seal(nil, socket.ParityIV(0), data, nil))
	}

	history := pb(historySync())
	write("history_sync.bin", history)
	var z bytes.Buffer
	w := zlib.NewWriter(&z)
	must(w.Write(history))
	must(0, w.Close())
	write("history_sync.zlib.bin", z.Bytes())
	write("session_1k.bin", seed("bench-session", 1024))

	key := testSyncKey(1)
	remote := newRemote(appstate.WAPatchCriticalUnblockLow)
	muts := make([]mutation, 1000)
	for i := range muts {
		muts[i] = mutation{key: key, index: fmt.Sprintf(`["contact","1555%07d@s.whatsapp.net"]`, i), version: 2, value: &waSyncAction.SyncActionValue{
			Timestamp: proto.Int64(1700000000000), ContactAction: &waSyncAction.ContactAction{FullName: proto.String(fmt.Sprintf("Invented Person %d", i)), FirstName: proto.String("Invented"), LidJID: proto.String(fmt.Sprintf("1000%011d@lid", i))},
		}}
	}
	write("appstate_1000.bin", pb(remote.patch(key, muts...)))

	media := seed("bench-media", 1<<20)
	media = bytes.Repeat(media, 64)
	mediaKey := seed("bench-media-key", 32)
	iv, ck, mk, _ := whatsmeow.ParityMediaKeys(mediaKey, whatsmeow.MediaVideo)
	var enc bytes.Buffer
	plainHash, encHash, _, _, err := cbcutil.EncryptStream(ck, iv, mk, bytes.NewReader(media), &enc)
	must(0, err)
	write("media_64m.enc.bin", enc.Bytes())

	dm := newScenario("bench/dm", "alice", "bob")
	dm.bundle("alice", "bob", 1, nil)
	dm.send("alice", "bob", "hello")
	dm.send("bob", "alice", "hi")
	setup := len(dm.in)
	for i := range 1000 {
		dm.encrypt("alice", "bob", seed(fmt.Sprintf("bench-dm-%d", i), 200))
	}
	write("signal_dm.json", dm.benchJSON(setup))

	ratchet := newScenario("bench/ratchet", "alice", "bob")
	ratchet.bundle("alice", "bob", 1, nil)
	ratchet.send("alice", "bob", "hello")
	ratchet.send("bob", "alice", "hi")
	setup = len(ratchet.in)
	for i := range 500 {
		ratchet.decrypt("bob", "alice", ratchet.encrypt("alice", "bob", seed(fmt.Sprintf("bench-ping-%d", i), 200)), true)
		ratchet.decrypt("alice", "bob", ratchet.encrypt("bob", "alice", seed(fmt.Sprintf("bench-pong-%d", i), 200)), true)
	}
	write("signal_dm_ratchet.json", ratchet.benchJSON(setup))

	group := newScenario("bench/group", "alice", "bob")
	group.processKey("bob", "alice", group.createKey("alice"), true)
	setup = len(group.in)
	for i := range 1000 {
		group.groupEncrypt("alice", seed(fmt.Sprintf("bench-group-%d", i), 200))
	}
	write("signal_group.json", group.benchJSON(setup))

	write("manifest.json", append(jsonBytes(M{
		"frame": M{"key": hx(frameKey), "counter": 0},
		"appstate": M{"name": remote.name, "key_id": hx(key.id), "key_data": hx(key.data), "state": stateJSON(appstate.HashState{}), "mutations": len(muts),
			"expected_hash": hx(remote.state.Hash[:]), "file": "appstate_1000.bin"},
		"media": M{"file": "media_64m.enc.bin", "media_key": hx(mediaKey), "info": whatsmeow.MediaVideo, "file_sha256": hx(plainHash), "file_enc_sha256": hx(encHash), "file_length": len(media)},
	}), '\n'))
}

func (s *scenario) benchJSON(setup int) []byte {
	area := &Area{name: s.name}
	op := "signal_session"
	if s.name == "bench/group" {
		op = "signal_group"
	}
	s.finish(area, op)
	c := area.cases[0]
	return append(jsonBytes(M{"name": c.Name, "op": c.Op, "setup_steps": setup, "in": c.In, "out": c.Out}), '\n')
}
