package main

import (
	"context"
	"errors"
	"fmt"
	"net"
	"net/http"

	"go.mau.fi/whatsmeow"
	"go.mau.fi/whatsmeow/store"
	"go.mau.fi/whatsmeow/types"
	"go.mau.fi/whatsmeow/util/keys"
)

var errLoopbackOnly = errors.New("the generator only connects to loopback")

func init() {
	http.DefaultTransport.(*http.Transport).Proxy = nil
	http.DefaultTransport.(*http.Transport).DialContext = func(ctx context.Context, network, addr string) (net.Conn, error) {
		host, _, err := net.SplitHostPort(addr)
		if err != nil || host != "127.0.0.1" {
			return nil, errLoopbackOnly
		}
		return (&net.Dialer{}).DialContext(ctx, network, addr)
	}
}

type memStore struct {
	store.NoopStore
	identities map[string][32]byte
	sessions   map[string][]byte
	preKeys    map[uint32]*keys.PreKey
	senderKeys map[string][]byte
	syncKeys   map[string]store.AppStateSyncKey
	macs       map[string][]byte
	secrets    map[string][]byte
	secretFrom map[string]types.JID
}

func newMemStore() *memStore {
	return &memStore{
		identities: map[string][32]byte{}, sessions: map[string][]byte{}, preKeys: map[uint32]*keys.PreKey{},
		senderKeys: map[string][]byte{}, syncKeys: map[string]store.AppStateSyncKey{},
		macs: map[string][]byte{}, secrets: map[string][]byte{}, secretFrom: map[string]types.JID{},
	}
}

func (m *memStore) PutIdentity(_ context.Context, addr string, key [32]byte) error {
	m.identities[addr] = key
	return nil
}

func (m *memStore) DeleteIdentity(_ context.Context, addr string) error {
	delete(m.identities, addr)
	return nil
}

func (m *memStore) IsTrustedIdentity(_ context.Context, addr string, key [32]byte) (bool, error) {
	old, ok := m.identities[addr]
	return !ok || old == key, nil
}

func (m *memStore) GetSession(_ context.Context, addr string) ([]byte, error) {
	return m.sessions[addr], nil
}

func (m *memStore) HasSession(_ context.Context, addr string) (bool, error) {
	return m.sessions[addr] != nil, nil
}

func (m *memStore) PutSession(_ context.Context, addr string, data []byte) error {
	m.sessions[addr] = clone(data)
	return nil
}

func (m *memStore) DeleteSession(_ context.Context, addr string) error {
	delete(m.sessions, addr)
	return nil
}

func (m *memStore) GetPreKey(_ context.Context, id uint32) (*keys.PreKey, error) {
	return m.preKeys[id], nil
}

func (m *memStore) RemovePreKey(_ context.Context, id uint32) error {
	delete(m.preKeys, id)
	return nil
}

func (m *memStore) PutSenderKey(_ context.Context, group, user string, data []byte) error {
	m.senderKeys[group+"|"+user] = clone(data)
	return nil
}

func (m *memStore) GetSenderKey(_ context.Context, group, user string) ([]byte, error) {
	return m.senderKeys[group+"|"+user], nil
}

func (m *memStore) GetAppStateSyncKey(_ context.Context, id []byte) (*store.AppStateSyncKey, error) {
	if key, ok := m.syncKeys[string(id)]; ok {
		return &key, nil
	}
	return nil, nil
}

func (m *memStore) PutAppStateMutationMACs(_ context.Context, name string, _ uint64, macs []store.AppStateMutationMAC) error {
	for _, mac := range macs {
		m.macs[name+"|"+hx(mac.IndexMAC)] = mac.ValueMAC
	}
	return nil
}

func (m *memStore) DeleteAppStateMutationMACs(_ context.Context, name string, macs [][]byte) error {
	for _, mac := range macs {
		delete(m.macs, name+"|"+hx(mac))
	}
	return nil
}

func (m *memStore) GetAppStateMutationMAC(_ context.Context, name string, mac []byte) ([]byte, error) {
	return m.macs[name+"|"+hx(mac)], nil
}

func secretKey(chat, sender types.JID, id string) string {
	return fmt.Sprintf("%s|%s|%s", chat, sender.ToNonAD(), id)
}

func (m *memStore) PutMessageSecret(_ context.Context, chat, sender types.JID, id string, secret []byte) error {
	m.secrets[secretKey(chat, sender, id)] = secret
	m.secretFrom[secretKey(chat, sender, id)] = sender.ToNonAD()
	return nil
}

func (m *memStore) GetMessageSecret(_ context.Context, chat, sender types.JID, id string) ([]byte, types.JID, error) {
	k := secretKey(chat, sender, id)
	return m.secrets[k], m.secretFrom[k], nil
}

func newDevice(label string, id *types.JID, lid types.JID) (*store.Device, *memStore) {
	mem := newMemStore()
	identity := keyPair(label + "-identity")
	spk := &keys.PreKey{KeyPair: *keyPair(label + "-signed-prekey"), KeyID: 0x010203}
	withRandom(label+"-signed-prekey", func() { spk.Signature = identity.Sign(&spk.KeyPair) })
	d := &store.Device{
		NoiseKey: keyPair(label + "-noise"), IdentityKey: identity, SignedPreKey: spk,
		RegistrationID: 0x1A2B3C4D, AdvSecretKey: seed(label+"-adv", 32), ID: id, LID: lid,
		Container: mem, LIDs: mem, Initialized: true,
	}
	d.SetAllStores(mem)
	return d, mem
}

func newClient(d *store.Device) *whatsmeow.Client {
	cli := whatsmeow.NewClient(d, nil)
	cli.EnableAutoReconnect = false
	return cli
}
