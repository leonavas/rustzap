package main

import (
	"context"
	"crypto/rand"
	"fmt"
	"strings"

	"google.golang.org/protobuf/proto"

	"go.mau.fi/whatsmeow"
	waBinary "go.mau.fi/whatsmeow/binary"
	"go.mau.fi/whatsmeow/proto/waCommon"
	"go.mau.fi/whatsmeow/proto/waE2E"
	"go.mau.fi/whatsmeow/proto/waMmsRetry"
	"go.mau.fi/whatsmeow/types"
	"go.mau.fi/whatsmeow/types/events"
	"go.mau.fi/whatsmeow/util/gcmutil"
)

func init() { generators = append(generators, generator{"message", genMessage}) }

type fixedReader struct{ b byte }

func (f fixedReader) Read(p []byte) (int, error) {
	for i := range p {
		p[i] = f.b
	}
	return len(p), nil
}

func genMessage(a *Area) {
	for _, b := range []byte{0x00, 0x01, 0x02, 0x07, 0x0e, 0x0f, 0x10, 0x13, 0xf0, 0xff} {
		plain := seed("pad", 21)
		old := rand.Reader
		rand.Reader = fixedReader{b}
		out := whatsmeow.ParityPad(clone(plain))
		rand.Reader = old
		a.add(fmt.Sprintf("pad/random_%02x", b), "message_pad", M{"plaintext": hx(plain), "random": hx([]byte{b})}, M{"padded": hx(out)}, nil)
	}
	unpad := func(name string, data []byte, version int, wantErr bool) {
		out, err := guard(func() ([]byte, error) { return whatsmeow.ParityUnpad(clone(data), version) })
		a.add("unpad/"+name, "message_unpad", M{"padded": hx(data), "version": version}, M{"plaintext": hx(out)}, err)
		check((err != nil) == wantErr, "unpad "+name)
	}
	unpad("one", []byte{9, 9, 1}, 2, false)
	unpad("fifteen", append([]byte{9}, []byte(strings.Repeat("\x0f", 15))...), 2, false)
	unpad("only_padding", []byte{3, 3, 3}, 2, false)
	unpad("zero_last_byte_kept", []byte{9, 9, 0}, 2, false)
	unpad("larger_than_block", append([]byte{9}, []byte(strings.Repeat("\x20", 32))...), 2, false)
	unpad("version_3_not_padded", []byte{9, 9, 1}, 3, false)
	unpad("version_3_empty", nil, 3, false)
	unpad("bad/empty", nil, 2, true)
	unpad("bad/mismatch", []byte{9, 9, 3, 3}, 2, true)
	unpad("bad/longer_than_data", []byte{4, 4, 4}, 2, true)

	user := func(u string, d uint16) types.JID {
		return types.JID{User: u, Device: d, Server: types.DefaultUserServer}
	}
	lid := func(u string, d uint16) types.JID {
		return types.JID{User: u, Device: d, Server: types.HiddenUserServer}
	}
	phash := func(name string, jids ...types.JID) {
		list := []any{}
		for _, j := range jids {
			list = append(list, jidJSON(j))
		}
		a.add("participant_hash/"+name, "participant_hash", M{"participants": list}, M{"hash": whatsmeow.ParityParticipantHash(jids)}, nil)
	}
	phash("empty")
	phash("one", user("15550001111", 0))
	phash("devices", user("15550001111", 0), user("15550001111", 7), user("15550001111", 12), user("15550002222", 0))
	phash("order_does_not_matter", user("15550002222", 0), user("15550001111", 12), user("15550001111", 7), user("15550001111", 0))
	phash("lid", lid("100000000000001", 0), lid("100000000000001", 3), lid("100000000000002", 0))
	phash("hosted", types.JID{User: "15550001111", Device: 99, Server: types.HostedServer}, user("15550001111", 0))
	phash("duplicate", user("15550001111", 0), user("15550001111", 0))

	genMsgSecrets(a)
	genReporting(a)
	genRetry(a)
}

type secretWorld struct {
	cli  *whatsmeow.Client
	mem  *memStore
	secs []byte
}

func genMsgSecrets(a *Area) {
	ctx := context.Background()
	pn := types.JID{User: "15550001111", Device: 7, Server: types.DefaultUserServer}
	own := types.JID{User: "100000000000001", Device: 7, Server: types.HiddenUserServer}
	other := types.JID{User: "100000000000002", Device: 3, Server: types.HiddenUserServer}
	otherPN := types.JID{User: "15550002222", Device: 3, Server: types.DefaultUserServer}
	group := types.NewJID("120363000000000001", types.GroupServer)
	const id = "3EB0AABBCCDDEEFF0011"
	secret := seed("message-secret", 32)

	cases := []struct {
		name string
		t    whatsmeow.MsgSecretType
	}{
		{"poll_vote", whatsmeow.EncSecretPollVote}, {"reaction", whatsmeow.EncSecretReaction}, {"comment", whatsmeow.EncSecretComment},
		{"report_token", whatsmeow.EncSecretReportToken}, {"event_response", whatsmeow.EncSecretEventResponse}, {"event_edit", whatsmeow.EncSecretEventEdit},
		{"message_edit", whatsmeow.EncSecretMessageEdit}, {"poll_edit", whatsmeow.EncSecretPollEdit}, {"poll_add_option", whatsmeow.EncSecretPollAddOption}, {"none", ""},
	}
	for _, c := range cases {
		key, aad := whatsmeow.ParityMsgSecretKey(c.t, own, id, other, secret)
		a.add("secret/key/"+c.name, "msg_secret_key", M{"use_case": c.t, "modification_sender": jidJSON(own), "original_id": id, "original_sender": jidJSON(other), "secret": hx(secret)},
			M{"key": hx(key), "aad": hx(aad)}, nil)
	}
	a.add("secret/bot_key", "bot_secret_key", M{"secret": hx(secret)}, M{"key": hx(whatsmeow.ParityBotHKDF(secret))}, nil)

	world := func() secretWorld {
		id2 := pn
		dev, mem := newDevice("alice", &id2, own)
		must(0, mem.PutMessageSecret(ctx, group, other, id, secret))
		return secretWorld{newClient(dev), mem, secret}
	}
	info := &types.MessageInfo{ID: id, MessageSource: types.MessageSource{Chat: group, Sender: other, IsGroup: true}}
	key := &waCommon.MessageKey{RemoteJID: proto.String(group.String()), FromMe: proto.Bool(false), ID: proto.String(id), Participant: proto.String(other.ToNonAD().String())}
	enc := func(name string, useCase whatsmeow.MsgSecretType, plain, iv, ct []byte) {
		a.add("secret/encrypt/"+name, "msg_secret_encrypt", M{
			"use_case": useCase, "modification_sender": jidJSON(own), "original_id": id, "original_sender": jidJSON(other), "secret": hx(secret), "iv": hx(iv), "plaintext": hx(plain),
		}, M{"ciphertext": hx(ct)}, nil)
	}
	w := world()
	options := []string{"Azul", "Verde", "Opção 3 🎈"}
	hashes := whatsmeow.HashPollOptions(options)
	a.add("poll/option_hashes", "poll_option_hashes", M{"options": options}, M{"hashes": hxs(hashes)}, nil)
	var vote *waE2E.Message
	var err error
	withRandom("vote", func() { vote, err = w.cli.BuildPollVote(ctx, info, options[:2]) })
	must(0, err)
	votePlain := pb(&waE2E.PollVoteMessage{SelectedOptions: hashes[:2]})
	enc("poll_vote", whatsmeow.EncSecretPollVote, votePlain, vote.PollUpdateMessage.Vote.EncIV, vote.PollUpdateMessage.Vote.EncPayload)
	var clear *waE2E.Message
	withRandom("vote-clear", func() { clear, err = w.cli.BuildPollVote(ctx, info, nil) })
	must(0, err)
	enc("poll_vote_cleared", whatsmeow.EncSecretPollVote, nil, clear.PollUpdateMessage.Vote.EncIV, clear.PollUpdateMessage.Vote.EncPayload)
	var reaction *waE2E.EncReactionMessage
	withRandom("reaction", func() {
		reaction, err = w.cli.EncryptReaction(ctx, info, &waE2E.ReactionMessage{Key: key, Text: proto.String("👍"), SenderTimestampMS: proto.Int64(1700000000000)})
	})
	must(0, err)
	enc("reaction", whatsmeow.EncSecretReaction, pb(&waE2E.ReactionMessage{Text: proto.String("👍"), SenderTimestampMS: proto.Int64(1700000000000)}), reaction.EncIV, reaction.EncPayload)
	var comment *waE2E.Message
	commentPlain := &waE2E.Message{Conversation: proto.String("invented comment")}
	withRandom("comment", func() { comment, err = w.cli.EncryptComment(ctx, info, commentPlain) })
	must(0, err)
	enc("comment", whatsmeow.EncSecretComment, pb(commentPlain), comment.EncCommentMessage.EncIV, comment.EncCommentMessage.EncPayload)
	edit := &waE2E.Message{ProtocolMessage: &waE2E.ProtocolMessage{Key: key, Type: waE2E.ProtocolMessage_MESSAGE_EDIT.Enum(), EditedMessage: commentPlain, TimestampMS: proto.Int64(1700000000000)}}
	secretMessage := func(t waE2E.SecretEncryptedMessage_SecretEncType, useCase whatsmeow.MsgSecretType) *waE2E.Message {
		var ct, iv []byte
		withRandom("secret-"+t.String(), func() {
			ct, iv, err = w.cli.DangerousInternals().EncryptMsgSecret(ctx, own, group, other, id, useCase, pb(edit))
		})
		must(0, err)
		enc(strings.ToLower(t.String()), useCase, pb(edit), iv, ct)
		return &waE2E.Message{SecretEncryptedMessage: &waE2E.SecretEncryptedMessage{TargetMessageKey: key, EncPayload: ct, EncIV: iv, SecretEncType: t.Enum()}}
	}

	event := func(sender types.JID, msg *waE2E.Message) *events.Message {
		return &events.Message{Info: types.MessageInfo{ID: "3EB0FFFF", MessageSource: types.MessageSource{Chat: group, Sender: sender, IsGroup: true}}, Message: msg}
	}
	dec := func(name string, w secretWorld, evt *events.Message, origin types.JID, wantErr bool) {
		out, err := guard(func() ([]byte, error) {
			switch {
			case evt.Message.PollUpdateMessage != nil:
				m, err := w.cli.DecryptPollVote(ctx, evt)
				return marshalOr(m, err)
			case evt.Message.EncReactionMessage != nil:
				m, err := w.cli.DecryptReaction(ctx, evt)
				return marshalOr(m, err)
			case evt.Message.EncCommentMessage != nil:
				m, err := w.cli.DecryptComment(ctx, evt)
				return marshalOr(m, err)
			default:
				m, err := w.cli.DecryptSecretEncryptedMessage(ctx, evt)
				return marshalOr(m, err)
			}
		})
		stored := []any{}
		for _, k := range sortedKeys(w.mem.secrets) {
			stored = append(stored, M{"chat": jidJSON(group), "lookup_sender": jidJSON(origin.ToNonAD()), "stored_sender": jidJSON(w.mem.secretFrom[k]), "id": id, "secret": hx(w.mem.secrets[k])})
		}
		a.add("secret/decrypt/"+name, "msg_secret_decrypt", M{
			"chat": jidJSON(group), "sender": jidJSON(evt.Info.Sender), "message": hx(pb(evt.Message)), "stored_secrets": stored,
		}, M{"plaintext": hx(out)}, err)
		check((err != nil) == wantErr, fmt.Sprintf("secret decrypt %s: %v", name, err))
	}
	vote.PollUpdateMessage.SenderTimestampMS = proto.Int64(1700000000000)
	fullEdit := secretMessage(waE2E.SecretEncryptedMessage_MESSAGE_EDIT, whatsmeow.EncSecretMessageEdit)
	dec("poll_vote", w, event(own, vote), other, false)
	dec("reaction", w, event(own, &waE2E.Message{EncReactionMessage: reaction}), other, false)
	dec("comment", w, event(own, comment), other, false)
	dec("message_edit", w, event(own, fullEdit), other, false)
	dec("poll_edit", w, event(own, secretMessage(waE2E.SecretEncryptedMessage_POLL_EDIT, whatsmeow.EncSecretPollEdit)), other, false)
	dec("poll_add_option", w, event(own, secretMessage(waE2E.SecretEncryptedMessage_POLL_ADD_OPTION, whatsmeow.EncSecretPollAddOption)), other, false)
	dec("event_edit", w, event(own, secretMessage(waE2E.SecretEncryptedMessage_EVENT_EDIT, whatsmeow.EncSecretEventEdit)), other, false)

	migrated := world()
	pnKey := proto.Clone(key).(*waCommon.MessageKey)
	pnKey.Participant = proto.String(otherPN.ToNonAD().String())
	migrated.mem.secrets = map[string][]byte{secretKey(group, otherPN, id): secret}
	migrated.mem.secretFrom = map[string]types.JID{secretKey(group, otherPN, id): other.ToNonAD()}
	moved := proto.Clone(vote).(*waE2E.Message)
	moved.PollUpdateMessage.PollCreationMessageKey = pnKey
	dec("retry_with_stored_sender", migrated, event(own, moved), otherPN, false)

	empty := world()
	empty.mem.secrets = map[string][]byte{}
	dec("bad/secret_not_stored", empty, event(own, vote), other, true)
	dec("bad/other_sender", w, event(types.JID{User: "100000000000003", Server: types.HiddenUserServer}, vote), other, true)
	wrong := world()
	wrong.mem.secrets[secretKey(group, other, id)] = flip(secret, 0)
	dec("bad/other_secret", wrong, event(own, vote), other, true)
	badPayload := func(name string, fn func(v *waE2E.PollEncValue)) {
		m := proto.Clone(vote).(*waE2E.Message)
		fn(m.PollUpdateMessage.Vote)
		dec("bad/"+name, w, event(own, m), other, true)
	}
	badPayload("tag", func(v *waE2E.PollEncValue) { v.EncPayload = flip(v.EncPayload, -1) })
	badPayload("payload_short", func(v *waE2E.PollEncValue) { v.EncPayload = v.EncPayload[:10] })
	badPayload("iv", func(v *waE2E.PollEncValue) { v.EncIV = flip(v.EncIV, 0) })
	badPayload("iv_length", func(v *waE2E.PollEncValue) { v.EncIV = v.EncIV[:11] })
	unknown := proto.Clone(fullEdit).(*waE2E.Message)
	unknown.SecretEncryptedMessage.SecretEncType = waE2E.SecretEncryptedMessage_MESSAGE_SCHEDULE.Enum()
	dec("bad/unsupported_type", w, event(own, unknown), other, true)
	mislabeled := proto.Clone(fullEdit).(*waE2E.Message)
	mislabeled.SecretEncryptedMessage.SecretEncType = waE2E.SecretEncryptedMessage_POLL_EDIT.Enum()
	dec("bad/mislabeled_type", w, event(own, mislabeled), other, true)
}

func marshalOr[T proto.Message](m T, err error) ([]byte, error) {
	if err != nil {
		return nil, err
	}
	return pb(m), nil
}

func genReporting(a *Area) {
	dev, _ := newDevice("alice", nil, types.EmptyJID)
	cli := newClient(dev)
	cli.SendReportingTokens = true
	sender := types.JID{User: "100000000000001", Device: 7, Server: types.HiddenUserServer}
	chat := types.NewJID("120363000000000001", types.GroupServer)
	mci := &waE2E.MessageContextInfo{MessageSecret: seed("reporting-secret", 32)}
	ctxInfo := &waE2E.ContextInfo{StanzaID: proto.String("3EB0"), IsForwarded: proto.Bool(true), ForwardingScore: proto.Uint32(3)}
	options := func(n int) (out []*waE2E.PollCreationMessage_Option) {
		for i := range n {
			out = append(out, &waE2E.PollCreationMessage_Option{OptionName: proto.String(fmt.Sprintf("option %d", i))})
		}
		return
	}
	msgs := []struct {
		name string
		msg  *waE2E.Message
	}{
		{"conversation", &waE2E.Message{Conversation: proto.String("invented text"), MessageContextInfo: mci}},
		{"extended_text", &waE2E.Message{ExtendedTextMessage: &waE2E.ExtendedTextMessage{Text: proto.String("invented"), MatchedText: proto.String("x"), ContextInfo: ctxInfo}, MessageContextInfo: mci}},
		{"extended_text_no_forward", &waE2E.Message{ExtendedTextMessage: &waE2E.ExtendedTextMessage{Text: proto.String("invented"), ContextInfo: &waE2E.ContextInfo{StanzaID: proto.String("3EB0")}}, MessageContextInfo: mci}},
		{"image", &waE2E.Message{ImageMessage: &waE2E.ImageMessage{Mimetype: proto.String("image/jpeg"), Caption: proto.String("c"), MediaKey: seed("k", 32), DirectPath: proto.String("/v/x"), FileSHA256: seed("h", 32), Height: proto.Uint32(10), ContextInfo: ctxInfo, ViewOnce: proto.Bool(true)}, MessageContextInfo: mci}},
		{"location", &waE2E.Message{LocationMessage: &waE2E.LocationMessage{DegreesLatitude: proto.Float64(1.5), DegreesLongitude: proto.Float64(-2.25), Name: proto.String("Invented Place")}, MessageContextInfo: mci}},
		{"document", &waE2E.Message{DocumentMessage: &waE2E.DocumentMessage{Mimetype: proto.String("application/pdf"), FileName: proto.String("a.pdf"), MediaKey: seed("k", 32), DirectPath: proto.String("/v/y"), Caption: proto.String("d")}, MessageContextInfo: mci}},
		{"poll_12_options", &waE2E.Message{PollCreationMessageV3: &waE2E.PollCreationMessage{Name: proto.String("Poll"), Options: options(12), SelectableOptionsCount: proto.Uint32(1), ContextInfo: ctxInfo}, MessageContextInfo: mci}},
		{"edit", &waE2E.Message{ProtocolMessage: &waE2E.ProtocolMessage{Key: &waCommon.MessageKey{ID: proto.String("3EB0AA")}, Type: waE2E.ProtocolMessage_MESSAGE_EDIT.Enum(), EditedMessage: &waE2E.Message{Conversation: proto.String("new")}, TimestampMS: proto.Int64(1700000000000)}, MessageContextInfo: mci}},
		{"ephemeral_not_covered", &waE2E.Message{EphemeralMessage: &waE2E.FutureProofMessage{Message: &waE2E.Message{Conversation: proto.String("x")}}, MessageContextInfo: mci}},
		{"view_once", &waE2E.Message{ViewOnceMessage: &waE2E.FutureProofMessage{Message: &waE2E.Message{Conversation: proto.String("x")}}, MessageContextInfo: mci}},
		{"contact", &waE2E.Message{ContactMessage: &waE2E.ContactMessage{DisplayName: proto.String("Invented"), Vcard: proto.String("BEGIN:VCARD\nEND:VCARD")}, MessageContextInfo: mci}},
		{"reaction_excluded", &waE2E.Message{ReactionMessage: &waE2E.ReactionMessage{Text: proto.String("x")}, MessageContextInfo: mci}},
	}
	for _, m := range msgs {
		data := pb(m.msg)
		node := cli.DangerousInternals().GetMessageReportingToken(data, m.msg, sender, chat, "3EB0AABBCCDDEEFF0011")
		a.add("reporting/"+m.name, "reporting_token", M{"message": hx(data), "sender": jidJSON(sender), "remote": jidJSON(chat), "id": "3EB0AABBCCDDEEFF0011", "secret": hx(mci.MessageSecret)},
			M{"content": hx(whatsmeow.ParityReportingContent(data)), "token": hx(node.GetChildByTag("reporting_token").Content.([]byte)), "included": cli.DangerousInternals().ShouldIncludeReportingToken(m.msg)}, nil)
	}
	raw := func(name string, data []byte) {
		out, err := guard(func() ([]byte, error) { return whatsmeow.ParityReportingContent(data), nil })
		a.add("reporting/raw/"+name, "reporting_content", M{"message": hx(data)}, M{"content": hx(out)}, err)
	}
	raw("empty", nil)
	raw("fields_out_of_order", cat([]byte{0x1a, 0x04, 0x1a, 0x02, 'h', 'i'}, []byte{0x0a, 0x01, 'z'}))
	raw("unknown_fields_skipped", cat([]byte{0x10, 0x05}, []byte{0x0a, 0x01, 'z'}, []byte{0x11, 1, 2, 3, 4, 5, 6, 7, 8}, []byte{0x15, 1, 2, 3, 4}))
	raw("group_wire_type_gives_nothing", cat([]byte{0x0a, 0x01, 'z'}, []byte{0x13}))
	raw("bad/length_past_end", []byte{0x0a, 0x05, 'z'})
}

func genRetry(a *Area) {
	const id = "3EB0AABBCCDDEEFF0011"
	mediaKey := seed("retry-media-key", 32)
	a.add("media_retry/key", "media_retry_key", M{"media_key": hx(mediaKey)}, M{"key": hx(whatsmeow.ParityRetryKey(mediaKey))}, nil)
	var ct, iv []byte
	var err error
	withRandom("retry-receipt", func() { ct, iv, err = whatsmeow.ParityEncryptRetryReceipt(id, mediaKey) })
	must(0, err)
	a.add("media_retry/receipt", "media_retry_receipt", M{"id": id, "media_key": hx(mediaKey), "iv": hx(iv)}, M{"ciphertext": hx(ct)}, nil)

	chat, sender := types.NewJID("120363000000000001", types.GroupServer), types.JID{User: "100000000000002", Server: types.HiddenUserServer}
	node := func(children ...waBinary.Node) waBinary.Node {
		return waBinary.Node{Tag: "notification", Attrs: waBinary.Attrs{"id": id, "t": "1700000000", "type": "mediaretry"}, Content: append(children, waBinary.Node{
			Tag: "rmr", Attrs: waBinary.Attrs{"jid": chat, "from_me": "false", "participant": sender},
		})}
	}
	encrypted := func(ct, iv []byte) waBinary.Node {
		return waBinary.Node{Tag: "encrypt", Content: []waBinary.Node{{Tag: "enc_p", Content: ct}, {Tag: "enc_iv", Content: iv}}}
	}
	iv = seed("retry-iv", 12)
	seal := func(plain []byte) []byte {
		return must(gcmutil.Encrypt(whatsmeow.ParityRetryKey(mediaKey), iv, plain, []byte(id)))
	}
	run := func(name string, n waBinary.Node, wantErr bool) {
		var out M
		evt, err := whatsmeow.ParityParseRetry(&n)
		if err == nil {
			var notif *waMmsRetry.MediaRetryNotification
			notif, err = guard(func() (*waMmsRetry.MediaRetryNotification, error) {
				return whatsmeow.DecryptMediaRetryNotification(evt, mediaKey)
			})
			if err == nil {
				out = M{"id": evt.MessageID, "chat": jidJSON(evt.ChatID), "sender": jidJSON(evt.SenderID), "from_me": evt.FromMe, "timestamp": evt.Timestamp.Unix(), "notification": hx(pb(notif)), "result": notif.GetResult().String(), "direct_path": notif.GetDirectPath()}
			}
		}
		a.add("media_retry/notification/"+name, "media_retry_notification", M{"node": nodeJSON(n), "media_key": hx(mediaKey)}, out, err)
		check((err != nil) == wantErr, fmt.Sprintf("media retry %s: %v", name, err))
	}
	ok := pb(&waMmsRetry.MediaRetryNotification{StanzaID: proto.String(id), DirectPath: proto.String("/v/new?x=1"), Result: waMmsRetry.MediaRetryNotification_SUCCESS.Enum()})
	run("success", node(encrypted(seal(ok), iv)), false)
	run("not_found", node(encrypted(seal(pb(&waMmsRetry.MediaRetryNotification{StanzaID: proto.String(id), Result: waMmsRetry.MediaRetryNotification_NOT_FOUND.Enum()})), iv)), false)
	run("bad/tag", node(encrypted(flip(seal(ok), -1), iv)), true)
	run("bad/iv_length", node(encrypted(seal(ok), iv[:11])), true)
	run("bad/protobuf", node(encrypted(seal([]byte{0x0a, 0x7f}), iv)), true)
	run("bad/error_code_2", node(waBinary.Node{Tag: "error", Attrs: waBinary.Attrs{"code": "2"}}), true)
	run("bad/error_code_9", node(waBinary.Node{Tag: "error", Attrs: waBinary.Attrs{"code": "9"}}), true)
	run("bad/no_payload", node(), true)
	run("bad/no_rmr", waBinary.Node{Tag: "notification", Attrs: waBinary.Attrs{"id": id, "t": "1700000000"}}, true)
}
