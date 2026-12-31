package main

import (
	"bytes"
	"compress/gzip"
	"context"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"time"

	"google.golang.org/protobuf/proto"

	"go.mau.fi/whatsmeow/appstate"
	"go.mau.fi/whatsmeow/appstate/lthash"
	waBinary "go.mau.fi/whatsmeow/binary"
	"go.mau.fi/whatsmeow/proto/waCommon"
	"go.mau.fi/whatsmeow/proto/waE2E"
	"go.mau.fi/whatsmeow/proto/waServerSync"
	"go.mau.fi/whatsmeow/proto/waSyncAction"
	"go.mau.fi/whatsmeow/proto/waSyncdSnapshotRecovery"
	"go.mau.fi/whatsmeow/store"
	"go.mau.fi/whatsmeow/types"
	"go.mau.fi/whatsmeow/util/cbcutil"
	waLog "go.mau.fi/whatsmeow/util/log"
)

func init() { generators = append(generators, generator{"appstate", genAppState}) }

type syncKey struct{ id, data []byte }

func testSyncKey(n int) syncKey {
	return syncKey{append([]byte{0, 0, 0, 0}, byte(n>>8), byte(n)), seed(fmt.Sprintf("sync-key-%d", n), 32)}
}

type mutation struct {
	remove  bool
	key     syncKey
	index   string
	version int32
	value   *waSyncAction.SyncActionValue
	iv      []byte
	edit    func(*waServerSync.SyncdMutation)
	plain   []byte
}

func (m mutation) encode() *waServerSync.SyncdMutation {
	keys := appstate.ParityExpandKeys(m.key.data)
	plain := m.plain
	if plain == nil {
		plain = pb(&waSyncAction.SyncActionData{Index: []byte(m.index), Value: m.value, Padding: []byte{}, Version: proto.Int32(m.version)})
	}
	iv := m.iv
	if iv == nil {
		iv = seed("iv:"+m.index, 16)
	}
	content := cat(iv, must(cbcutil.Encrypt(keys.ValueEncryption, iv, plain)))
	op := waServerSync.SyncdMutation_SET
	if m.remove {
		op = waServerSync.SyncdMutation_REMOVE
	}
	out := &waServerSync.SyncdMutation{Operation: op.Enum(), Record: &waServerSync.SyncdRecord{
		Index: &waServerSync.SyncdIndex{Blob: hmacSum(keys.Index, []byte(m.index))},
		Value: &waServerSync.SyncdValue{Blob: cat(content, appstate.ParityContentMAC(op, content, m.key.id, keys.ValueMAC))},
		KeyID: &waServerSync.KeyId{ID: m.key.id},
	}}
	if m.edit != nil {
		m.edit(out)
	}
	return out
}

type remoteState struct {
	name  appstate.WAPatchName
	state appstate.HashState
	macs  map[string][]byte
}

func valueMAC(m *waServerSync.SyncdMutation) []byte {
	blob := m.GetRecord().GetValue().GetBlob()
	return blob[max(0, len(blob)-32):]
}

func (r *remoteState) apply(m *waServerSync.SyncdMutation) {
	idx := string(m.GetRecord().GetIndex().GetBlob())
	var sub, add [][]byte
	if old := r.macs[idx]; old != nil {
		sub = [][]byte{old}
	}
	delete(r.macs, idx)
	if m.GetOperation() == waServerSync.SyncdMutation_SET {
		add = [][]byte{valueMAC(m)}
		r.macs[idx] = valueMAC(m)
	}
	lthash.WAPatchIntegrity.SubtractThenAddInPlace(r.state.Hash[:], sub, add)
}

func (r *remoteState) patch(key syncKey, muts ...mutation) *waServerSync.SyncdPatch {
	keys := appstate.ParityExpandKeys(key.data)
	p := &waServerSync.SyncdPatch{KeyID: &waServerSync.KeyId{ID: key.id}}
	for _, m := range muts {
		enc := m.encode()
		p.Mutations = append(p.Mutations, enc)
		r.apply(enc)
	}
	r.state.Version++
	p.Version = &waServerSync.SyncdVersion{Version: proto.Uint64(r.state.Version)}
	p.SnapshotMAC = r.state.ParitySnapshotMAC(r.name, keys.SnapshotMAC)
	p.PatchMAC = appstate.ParityPatchMAC(p, r.name, keys.PatchMAC, r.state.Version)
	return p
}

func (r *remoteState) snapshot(key syncKey, version uint64, muts ...mutation) *waServerSync.SyncdSnapshot {
	keys := appstate.ParityExpandKeys(key.data)
	s := &waServerSync.SyncdSnapshot{Version: &waServerSync.SyncdVersion{Version: proto.Uint64(version)}, KeyID: &waServerSync.KeyId{ID: key.id}}
	for _, m := range muts {
		enc := m.encode()
		s.Records = append(s.Records, enc.Record)
		r.apply(enc)
	}
	r.state.Version = version
	s.Mac = r.state.ParitySnapshotMAC(r.name, keys.SnapshotMAC)
	return s
}

func newRemote(name appstate.WAPatchName) *remoteState {
	return &remoteState{name: name, macs: map[string][]byte{}}
}

func (r *remoteState) clone() *remoteState {
	c := newRemote(r.name)
	c.state = r.state
	for k, v := range r.macs {
		c.macs[k] = v
	}
	return c
}

func macsJSON(macs map[string][]byte) []any {
	out := []any{}
	for _, k := range sortedKeys(macs) {
		out = append(out, []string{hx([]byte(k)), hx(macs[k])})
	}
	return out
}

func stateJSON(s appstate.HashState) M { return M{"version": s.Version, "hash": hx(s.Hash[:])} }

func mutationsJSON(muts []appstate.Mutation) []any {
	out := []any{}
	for _, m := range muts {
		out = append(out, M{
			"operation": m.Operation.String(), "index": m.Index, "version": m.Version, "value": hx(pb(m.Action)), "key_id": hx(m.KeyID),
			"index_mac": hx(m.IndexMAC), "value_mac": hx(m.ValueMAC), "patch_version": m.PatchVersion,
		})
	}
	return out
}

func genAppState(a *Area) {
	ctx := context.Background()
	k1, k2 := testSyncKey(1), testSyncKey(2)

	for i := range 3 {
		k := testSyncKey(i)
		e := appstate.ParityExpandKeys(k.data)
		a.add(fmt.Sprintf("keys/expand/%d", i), "app_state_expand_keys", M{"key_data": hx(k.data)}, M{
			"index": hx(e.Index), "value_encryption": hx(e.ValueEncryption), "value_mac": hx(e.ValueMAC), "snapshot_mac": hx(e.SnapshotMAC), "patch_mac": hx(e.PatchMAC),
		}, nil)
	}

	items := make([][]byte, 20)
	for i := range items {
		items[i] = seed(fmt.Sprintf("lthash-%d", i), 32)
	}
	lt := func(name string, base []byte, sub, add [][]byte) []byte {
		out := lthash.WAPatchIntegrity.SubtractThenAdd(base, sub, add)
		a.add("lthash/"+name, "lthash", M{"base": hx(base), "subtract": hxs(sub), "add": hxs(add)}, M{"hash": hx(out)}, nil)
		return out
	}
	zero := make([]byte, 128)
	lt("empty", zero, nil, nil)
	one := lt("add_one", zero, nil, items[:1])
	check(bytes.Equal(lt("remove_one", one, items[:1], nil), zero), "lthash is not reversible")
	all := lt("add_twenty", zero, nil, items)
	lt("replace_three", all, items[:3], [][]byte{seed("n1", 32), seed("n2", 32), seed("n3", 32)})
	lt("underflow", zero, items[:2], nil)
	lt("overflow", bytes.Repeat([]byte{0xff}, 128), nil, items[:2])

	e1 := appstate.ParityExpandKeys(k1.data)
	for _, op := range []waServerSync.SyncdMutation_SyncdOperation{waServerSync.SyncdMutation_SET, waServerSync.SyncdMutation_REMOVE} {
		content := seed("content", 48)
		a.add("mac/value/"+op.String(), "app_state_value_mac", M{"operation": op.String(), "content": hx(content), "key_id": hx(k1.id), "value_mac_key": hx(e1.ValueMAC)},
			M{"mac": hx(appstate.ParityContentMAC(op, content, k1.id, e1.ValueMAC))}, nil)
	}
	for _, name := range appstate.AllPatchNames {
		st := appstate.HashState{Version: 300, Hash: [128]byte(all)}
		a.add("mac/snapshot/"+string(name), "app_state_snapshot_mac", M{"state": stateJSON(st), "name": name, "snapshot_mac_key": hx(e1.SnapshotMAC)},
			M{"mac": hx(st.ParitySnapshotMAC(name, e1.SnapshotMAC))}, nil)
	}
	a.add("mac/index", "app_state_index_mac", M{"index": hx([]byte(`["mute","15550001111@s.whatsapp.net"]`)), "index_key": hx(e1.Index)}, M{"mac": hx(hmacSum(e1.Index, []byte(`["mute","15550001111@s.whatsapp.net"]`)))}, nil)

	genAppStateBuild(a, k1)

	decode := func(name string, before *remoteState, list *appstate.PatchList, keys []syncKey, validate bool, wantErr string) {
		dev, mem := newDevice("alice", nil, types.EmptyJID)
		keyList := []any{}
		for _, k := range keys {
			mem.syncKeys[string(k.id)] = store.AppStateSyncKey{Data: k.data}
			keyList = append(keyList, M{"id": hx(k.id), "data": hx(k.data)})
		}
		for idx, mac := range before.macs {
			mem.macs[string(before.name)+"|"+hx([]byte(idx))] = mac
		}
		in := M{"name": before.name, "keys": keyList, "state": stateJSON(before.state), "stored_macs": macsJSON(before.macs), "snapshot": nil, "validate_macs": validate}
		if list.Snapshot != nil {
			in["snapshot"] = hx(pb(list.Snapshot))
		}
		patches := []string{}
		for _, p := range list.Patches {
			patches = append(patches, hx(pb(p)))
		}
		in["patches"] = patches
		list.Name = before.name
		type result struct {
			muts  []appstate.Mutation
			state appstate.HashState
		}
		res, err := guard(func() (result, error) {
			muts, st, err := appstate.NewProcessor(dev, waLog.Noop).DecodePatches(ctx, list, before.state, validate)
			return result{muts, st}, err
		})
		var out M
		if err == nil {
			after := map[string][]byte{}
			for k, v := range mem.macs {
				after[string(must(hex.DecodeString(k[len(before.name)+1:])))] = v
			}
			out = M{"state": stateJSON(res.state), "mutations": mutationsJSON(res.muts), "stored_macs": macsJSON(after)}
		}
		a.add("decode/"+name, "app_state_decode", in, out, err)
		check((err != nil) == (wantErr != ""), fmt.Sprintf("app state %s: %v", name, err))
		if wantErr != "" {
			check(bytes.Contains([]byte(err.Error()), []byte(wantErr)), fmt.Sprintf("app state %s: %v", name, err))
		}
	}
	patchList := func(p ...*waServerSync.SyncdPatch) *appstate.PatchList { return &appstate.PatchList{Patches: p} }

	mute := func(user string, on bool) mutation {
		return mutation{key: k1, index: `["mute","` + user + `@s.whatsapp.net"]`, version: 2, value: &waSyncAction.SyncActionValue{
			Timestamp: proto.Int64(1700000000000), MuteAction: &waSyncAction.MuteAction{Muted: &on, MuteEndTimestamp: proto.Int64(-1)},
		}}
	}
	contact := func(i int) mutation {
		return mutation{key: k1, index: fmt.Sprintf(`["contact","1555000%04d@s.whatsapp.net"]`, i), version: 2, value: &waSyncAction.SyncActionValue{
			Timestamp: proto.Int64(1700000000000 + int64(i)), ContactAction: &waSyncAction.ContactAction{FullName: proto.String(fmt.Sprintf("Invented Person %d", i)), FirstName: proto.String("Invented")},
		}}
	}
	removed := func(m mutation) mutation { m.remove = true; m.iv = seed("iv-remove:"+m.index, 16); return m }
	withKey := func(m mutation, k syncKey) mutation { m.key = k; return m }
	withIV := func(m mutation, label string) mutation { m.iv = seed(label, 16); return m }
	keys := []syncKey{k1, k2}

	fresh := newRemote(appstate.WAPatchRegularHigh)
	r := fresh.clone()
	p1 := r.patch(k1, mute("15550001111", true), mute("15550002222", false))
	afterP1 := r.clone()
	decode("first_patch", fresh, patchList(p1), keys, true, "")
	p2 := r.patch(k2, withKey(withIV(mute("15550001111", false), "overwrite"), k2), removed(mute("15550002222", false)), mute("15550003333", true))
	afterP2 := r.clone()
	decode("overwrite_remove_add", afterP1, patchList(p2), keys, true, "")
	decode("two_patches", fresh, patchList(p1, p2), keys, true, "")
	decode("no_patches", afterP2, patchList(), keys, true, "")
	{
		r := afterP2.clone()
		p := r.patch(k1, mute("15550004444", true), withIV(mute("15550004444", false), "second"), removed(mute("15550004444", false)), withIV(mute("15550004444", true), "third"))
		decode("same_index_four_times", afterP2, patchList(p), keys, true, "")
		r = afterP2.clone()
		decode("remove_unknown_index", afterP2, patchList(r.patch(k1, removed(mute("15550009999", true)))), keys, true, "")
		r = afterP2.clone()
		decode("empty_patch", afterP2, patchList(r.patch(k1)), keys, true, "")
	}
	snapMuts := make([]mutation, 25)
	for i := range snapMuts {
		snapMuts[i] = contact(i)
	}
	contacts := newRemote(appstate.WAPatchCriticalUnblockLow)
	rs := contacts.clone()
	snap := rs.snapshot(k1, 42, snapMuts...)
	afterSnap := rs.clone()
	decode("snapshot", contacts, &appstate.PatchList{Snapshot: snap}, keys, true, "")
	next := rs.patch(k1, removed(contact(3)), withIV(contact(4), "again"), contact(99))
	decode("snapshot_and_patch", contacts, &appstate.PatchList{Snapshot: snap, Patches: []*waServerSync.SyncdPatch{next}}, keys, true, "")
	decode("patch_after_snapshot", afterSnap, patchList(next), keys, true, "")
	decode("snapshot_empty", contacts, &appstate.PatchList{Snapshot: contacts.clone().snapshot(k1, 5)}, keys, true, "")

	resign := func(base *remoteState, p *waServerSync.SyncdPatch) *waServerSync.SyncdPatch {
		p.PatchMAC = appstate.ParityPatchMAC(p, base.name, e1.PatchMAC, p.GetVersion().GetVersion())
		return p
	}
	oneMute := func(base *remoteState, m mutation) *waServerSync.SyncdPatch { return base.clone().patch(k1, m) }
	good := mute("15550005555", true)
	edited := func(fn func(*waServerSync.SyncdMutation)) mutation { m := good; m.edit = fn; return m }

	p := oneMute(afterP2, good)
	p.SnapshotMAC = flip(p.SnapshotMAC, 0)
	decode("lthash_mismatch_ignored_when_patch_mac_is_valid", afterP2, patchList(resign(afterP2, p)), keys, true, "")
	decode("bad/lthash_mismatch_and_patch_mac", afterP2, patchList(func() *waServerSync.SyncdPatch {
		p := oneMute(afterP2, good)
		p.SnapshotMAC = flip(p.SnapshotMAC, 0)
		return p
	}()), keys, true, "mismatching patch MAC")
	decode("bad/version_skipped", afterP1, patchList(oneMute(afterP2, good)), keys, true, "mismatching LTHash")
	decode("bad/empty_state_at_later_version", fresh, patchList(p2), keys, true, "mismatching LTHash")
	decode("bad/patch_mac", afterP2, patchList(func() *waServerSync.SyncdPatch {
		p := oneMute(afterP2, good)
		p.PatchMAC = flip(p.PatchMAC, 31)
		return p
	}()), keys, true, "mismatching patch MAC")
	decode("bad/patch_mac_missing", afterP2, patchList(func() *waServerSync.SyncdPatch {
		p := oneMute(afterP2, good)
		p.PatchMAC = nil
		return p
	}()), keys, true, "mismatching patch MAC")
	decode("bad/value_ciphertext", afterP2, patchList(oneMute(afterP2, edited(func(m *waServerSync.SyncdMutation) {
		m.Record.Value.Blob = flip(m.Record.Value.Blob, 20)
	}))), keys, true, "mismatching content MAC")
	decode("bad/value_mac", afterP2, patchList(oneMute(afterP2, edited(func(m *waServerSync.SyncdMutation) {
		m.Record.Value.Blob = flip(m.Record.Value.Blob, -1)
	}))), keys, true, "mismatching content MAC")
	decode("bad/operation_changed", afterP2, patchList(oneMute(afterP2, edited(func(m *waServerSync.SyncdMutation) {
		m.Operation = waServerSync.SyncdMutation_REMOVE.Enum()
	}))), keys, true, "mismatching content MAC")
	decode("bad/index_mac", afterP2, patchList(oneMute(afterP2, edited(func(m *waServerSync.SyncdMutation) {
		m.Record.Index.Blob = flip(m.Record.Index.Blob, 0)
	}))), keys, true, "mismatching index MAC")
	decode("bad/value_shorter_than_mac", afterP2, patchList(oneMute(afterP2, good), func() *waServerSync.SyncdPatch {
		p := oneMute(afterP2, good)
		p.Mutations[0].Record.Value.Blob = p.Mutations[0].Record.Value.Blob[:31]
		return p
	}()), keys, true, "go panic")
	raw := func(content []byte) mutation {
		return edited(func(m *waServerSync.SyncdMutation) {
			m.Record.Value.Blob = cat(content, appstate.ParityContentMAC(waServerSync.SyncdMutation_SET, content, k1.id, e1.ValueMAC))
		})
	}
	decode("bad/value_shorter_than_iv", afterP2, patchList(oneMute(afterP2, raw(seed("short", 15)))), keys, true, "go panic")
	decode("bad/value_only_iv", afterP2, patchList(oneMute(afterP2, raw(seed("short", 16)))), keys, true, "multiple of block size")
	decode("bad/value_partial_block", afterP2, patchList(oneMute(afterP2, raw(seed("short", 40)))), keys, true, "multiple of block size")
	badPlain := good
	badPlain.plain = []byte{0x0a, 0x7f, 1}
	decode("bad/value_protobuf", afterP2, patchList(oneMute(afterP2, badPlain)), keys, true, "failed to unmarshal mutation")
	badIndex := good
	badIndex.index = "not json"
	decode("bad/index_json", afterP2, patchList(oneMute(afterP2, badIndex)), keys, true, "failed to unmarshal index")
	decode("bad/unknown_patch_key", afterP2, patchList(afterP2.clone().patch(testSyncKey(3), good)), keys, true, "didn't find app state key")
	decode("bad/unknown_mutation_key", afterP2, patchList(oneMute(afterP2, withKey(good, testSyncKey(3)))), keys, true, "didn't find app state key")
	badSnap := proto.Clone(snap).(*waServerSync.SyncdSnapshot)
	badSnap.Mac = flip(badSnap.Mac, 0)
	decode("bad/snapshot_mac", contacts, &appstate.PatchList{Snapshot: badSnap}, keys, true, "mismatching LTHash")
	decode("snapshot_mac_not_validated", contacts, &appstate.PatchList{Snapshot: badSnap}, keys, false, "")
	missing := proto.Clone(snap).(*waServerSync.SyncdSnapshot)
	missing.Records = missing.Records[1:]
	decode("bad/snapshot_missing_record", contacts, &appstate.PatchList{Snapshot: missing}, keys, true, "mismatching LTHash")

	genAppStateParse(a, snap, p1, p2)
	genAppStateRecovery(a, afterSnap, k1)
}

func genAppStateBuild(a *Area, key syncKey) {
	ctx := context.Background()
	user, group := types.NewJID("15550001111", types.DefaultUserServer), types.NewJID("120363000000000001", types.GroupServer)
	last := time.Unix(1700000100, 0)
	msgKey := &waCommon.MessageKey{RemoteJID: proto.String(user.String()), FromMe: proto.Bool(false), ID: proto.String("3EB0AABBCCDDEEFF0011")}
	builds := []struct {
		name string
		in   M
		p    appstate.PatchInfo
	}{
		{"mute_forever", M{"target": jidJSON(group), "mute": true}, appstate.BuildMuteAbs(group, true, nil)},
		{"mute_until", M{"target": jidJSON(group), "mute": true, "end_timestamp": int64(1800000000000)}, appstate.BuildMuteAbs(group, true, proto.Int64(1800000000000))},
		{"unmute", M{"target": jidJSON(group), "mute": false}, appstate.BuildMuteAbs(group, false, nil)},
		{"pin", M{"target": jidJSON(user), "pin": true}, appstate.BuildPin(user, true)},
		{"unpin", M{"target": jidJSON(user), "pin": false}, appstate.BuildPin(user, false)},
		{"archive", M{"target": jidJSON(user), "archive": true, "last_timestamp": last.Unix(), "last_key": hx(pb(msgKey))}, appstate.BuildArchive(user, true, last, msgKey)},
		{"unarchive", M{"target": jidJSON(user), "archive": false, "last_timestamp": last.Unix()}, appstate.BuildArchive(user, false, last, nil)},
		{"mark_read", M{"target": jidJSON(user), "read": true, "last_timestamp": last.Unix(), "last_key": hx(pb(msgKey))}, appstate.BuildMarkChatAsRead(user, true, last, msgKey)},
		{"mark_unread", M{"target": jidJSON(user), "read": false, "last_timestamp": last.Unix()}, appstate.BuildMarkChatAsRead(user, false, last, nil)},
		{"star", M{"target": jidJSON(group), "sender": jidJSON(user), "message_id": "3EB0AA", "from_me": false, "starred": true}, appstate.BuildStar(group, user, "3EB0AA", false, true)},
		{"star_own_dm", M{"target": jidJSON(user), "sender": jidJSON(user), "message_id": "3EB0AA", "from_me": true, "starred": false}, appstate.BuildStar(user, user, "3EB0AA", true, false)},
		{"label_chat", M{"target": jidJSON(user), "label_id": "4", "labeled": true}, appstate.BuildLabelChat(user, "4", true)},
		{"label_message", M{"target": jidJSON(user), "label_id": "4", "message_id": "3EB0AA", "labeled": true}, appstate.BuildLabelMessage(user, "4", "3EB0AA", true)},
		{"label_edit", M{"label_id": "4", "name": "Invented", "color": 3, "deleted": false}, appstate.BuildLabelEdit("4", "Invented", 3, false)},
		{"label_id_escaped", M{"label_id": `a<b>&"\é`, "name": "x", "color": 0, "deleted": true}, appstate.BuildLabelEdit(`a<b>&"\é`, "x", 0, true)},
		{"push_name", M{"push_name": "Pessoa Inventada"}, appstate.BuildSettingPushName("Pessoa Inventada")},
		{"delete_chat", M{"target": jidJSON(user), "delete_media": true, "last_timestamp": last.Unix(), "last_key": hx(pb(msgKey))}, appstate.BuildDeleteChat(user, last, msgKey, true)},
	}
	for _, b := range builds {
		muts := []any{}
		for _, m := range b.p.Mutations {
			muts = append(muts, M{"index": m.Index, "version": m.Version, "value": hx(pb(m.Value))})
		}
		b.in["builder"] = b.name
		a.add("build/"+b.name, "app_state_build", b.in, M{"type": b.p.Type, "mutations": muts}, nil)

		dev, mem := newDevice("alice", nil, types.EmptyJID)
		mem.syncKeys[string(key.id)] = store.AppStateSyncKey{Data: key.data}
		stored := map[string][]byte{}
		state := appstate.HashState{}
		if b.name == "archive" || b.name == "mute_until" {
			keys := appstate.ParityExpandKeys(key.data)
			first := must(json.Marshal(b.p.Mutations[0].Index))
			idx, old := hmacSum(keys.Index, first), seed("old-value-mac", 32)
			stored[string(idx)] = old
			mem.macs[string(b.p.Type)+"|"+hx(idx)] = old
			state.Version = 11
			lthash.WAPatchIntegrity.SubtractThenAddInPlace(state.Hash[:], nil, [][]byte{old})
		}
		b.p.Timestamp = time.UnixMilli(1700000200123)
		var patch []byte
		var err error
		random := withRandom("encode:"+b.name, func() {
			patch, err = appstate.NewProcessor(dev, waLog.Noop).EncodePatch(ctx, key.id, state, b.p)
		})
		must(0, err)
		ivs := []string{}
		for i := range b.p.Mutations {
			ivs = append(ivs, hx(random[i*16:(i+1)*16]))
		}
		a.add("encode/"+b.name, "app_state_encode", M{
			"key_id": hx(key.id), "key_data": hx(key.data), "state": stateJSON(state), "stored_macs": macsJSON(stored), "type": b.p.Type,
			"mutations": muts, "timestamp_ms": b.p.Timestamp.UnixMilli(), "ivs": ivs,
		}, M{"patch": hx(patch)}, nil)
	}
	dev, _ := newDevice("alice", nil, types.EmptyJID)
	_, err := appstate.NewProcessor(dev, waLog.Noop).EncodePatch(ctx, key.id, appstate.HashState{}, appstate.BuildPin(user, true))
	a.add("encode/bad/unknown_key", "app_state_encode", M{"key_id": hx(key.id), "key_data": nil, "state": stateJSON(appstate.HashState{}), "stored_macs": []any{}, "type": "regular_low", "mutations": []any{}, "timestamp_ms": 0, "ivs": []any{}}, nil, err)
	a.wantErr("encode/bad/unknown_key")
}

func genAppStateParse(a *Area, snap *waServerSync.SyncdSnapshot, patches ...*waServerSync.SyncdPatch) {
	external := map[string][]byte{"/snapshot": pb(snap), "/mutations": pb(&waServerSync.SyncdMutations{Mutations: patches[1].Mutations}), "/empty": {}, "/broken": {0x0a, 0x7f, 1}}
	parse := func(name string, node waBinary.Node, wantErr bool) {
		list, err := appstate.ParsePatchList(context.Background(), &node, func(_ context.Context, ref *waServerSync.ExternalBlobReference) ([]byte, error) {
			if data, ok := external[ref.GetDirectPath()]; ok {
				return data, nil
			}
			return nil, errors.New("download failed")
		})
		blobs := M{}
		for k, v := range external {
			blobs[k] = hx(v)
		}
		var out M
		if err == nil {
			ps := []string{}
			for _, p := range list.Patches {
				ps = append(ps, hx(pb(p)))
			}
			out = M{"name": list.Name, "has_more_patches": list.HasMorePatches, "patches": ps, "snapshot": nil}
			if list.Snapshot != nil {
				out["snapshot"] = hx(pb(list.Snapshot))
			}
		}
		a.add("parse/"+name, "app_state_parse", M{"node": nodeJSON(node), "external": blobs}, out, err)
		check((err != nil) == wantErr, fmt.Sprintf("app state parse %s: %v", name, err))
	}
	ref := func(path string) *waServerSync.ExternalBlobReference {
		return &waServerSync.ExternalBlobReference{DirectPath: &path, MediaKey: seed("external-key", 32)}
	}
	ext := func(path string) []byte {
		p := proto.Clone(patches[1]).(*waServerSync.SyncdPatch)
		p.Mutations, p.ExternalMutations = nil, ref(path)
		return pb(p)
	}
	collection := func(attrs waBinary.Attrs, content ...waBinary.Node) waBinary.Node {
		return waBinary.Node{Tag: "collection", Attrs: attrs, Content: content}
	}
	list := func(blobs ...[]byte) waBinary.Node {
		n := waBinary.Node{Tag: "patches"}
		var children []waBinary.Node
		for _, b := range blobs {
			children = append(children, waBinary.Node{Tag: "patch", Content: b})
		}
		n.Content = children
		return n
	}
	attrs := waBinary.Attrs{"name": "regular_high", "has_more_patches": "true"}
	parse("inline_patches", collection(attrs, list(pb(patches[0]), pb(patches[1]))), false)
	parse("external_mutations", collection(attrs, list(ext("/mutations"))), false)
	parse("snapshot", collection(waBinary.Attrs{"name": "regular"}, waBinary.Node{Tag: "snapshot", Content: pb(ref("/snapshot"))}), false)
	parse("nothing", collection(waBinary.Attrs{"name": "regular"}), false)
	parse("bad/external_empty", collection(attrs, list(ext("/empty"))), true)
	parse("bad/external_broken", collection(attrs, list(ext("/broken"))), true)
	parse("bad/external_not_found", collection(attrs, list(ext("/other"))), true)
	parse("bad/patch_protobuf", collection(attrs, list([]byte{0x0a, 0x7f, 1})), true)
	parse("bad/name_missing", collection(nil, list(pb(patches[0]))), true)
}

func genAppStateRecovery(a *Area, r *remoteState, key syncKey) {
	rec := &waSyncdSnapshotRecovery.SyncdSnapshotRecovery{
		Version: &waSyncdSnapshotRecovery.SyncdVersion{Version: proto.Uint64(77)}, CollectionName: proto.String(string(r.name)), CollectionLthash: r.state.Hash[:],
	}
	for i := range 3 {
		rec.MutationRecords = append(rec.MutationRecords, &waSyncdSnapshotRecovery.SyncdPlainTextRecord{
			KeyID: key.id, Mac: seed(fmt.Sprintf("recovery-mac-%d", i), 32),
			Value: &waSyncAction.SyncActionData{Index: fmt.Appendf(nil, `["contact","1555000%04d@s.whatsapp.net"]`, i), Version: proto.Int32(2), Value: &waSyncAction.SyncActionValue{
				Timestamp: proto.Int64(1700000000000), ContactAction: &waSyncAction.ContactAction{FullName: proto.String("Invented")},
			}},
		})
	}
	run := func(name string, data []byte, compressed bool, wantErr bool) {
		dev, mem := newDevice("alice", nil, types.EmptyJID)
		mem.syncKeys[string(key.id)] = store.AppStateSyncKey{Data: key.data}
		in := M{"data": hx(data), "compressed": compressed, "keys": []any{M{"id": hx(key.id), "data": hx(key.data)}}}
		parsed, err := appstate.ParseRecovery(&waE2E.PeerDataOperationRequestResponseMessage_PeerDataOperationResult_SyncDSnapshotFatalRecoveryResponse{
			CollectionSnapshot: data, IsCompressed: &compressed,
		})
		var out M
		if err == nil {
			var muts []appstate.Mutation
			muts, err = appstate.NewProcessor(dev, waLog.Noop).ProcessRecovery(context.Background(), parsed)
			out = M{"name": parsed.GetCollectionName(), "version": parsed.GetVersion().GetVersion(), "hash": hx(parsed.GetCollectionLthash()), "mutations": mutationsJSON(muts)}
		}
		a.add("recovery/"+name, "app_state_recovery", in, out, err)
		check((err != nil) == wantErr, fmt.Sprintf("recovery %s: %v", name, err))
	}
	plain := pb(rec)
	var buf bytes.Buffer
	w := gzip.NewWriter(&buf)
	must(w.Write(plain))
	must(0, w.Close())
	run("plain", plain, false, false)
	run("gzip", buf.Bytes(), true, false)
	run("bad/gzip_truncated", buf.Bytes()[:buf.Len()-12], true, true)
	run("bad/gzip_checksum", flip(buf.Bytes(), -8), true, true)
	run("bad/not_gzip", plain, true, true)
	rec.CollectionLthash = rec.CollectionLthash[:127]
	run("bad/hash_length", pb(rec), false, true)
}
