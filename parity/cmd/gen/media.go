package main

import (
	"bytes"
	"context"
	"crypto/aes"
	"crypto/cipher"
	"crypto/sha256"
	"errors"
	"fmt"
	"io"
	"net/http"

	"go.mau.fi/whatsmeow"
	waBinary "go.mau.fi/whatsmeow/binary"
	"go.mau.fi/whatsmeow/types"
	"go.mau.fi/whatsmeow/util/cbcutil"
)

func init() { generators = append(generators, generator{"media", genMedia}) }

type mediaHost struct {
	files    map[string][]byte
	requests []M
	response []byte
}

func (h *mediaHost) RoundTrip(r *http.Request) (*http.Response, error) {
	req := M{"method": r.Method, "url": r.URL.String(), "origin": r.Header.Get("Origin"), "referer": r.Header.Get("Referer")}
	data, ok := h.files[r.URL.Path]
	if r.Method == http.MethodPost {
		req["body"] = hx(must(io.ReadAll(r.Body)))
		req["content_length"] = r.ContentLength
		data, ok = h.response, true
	}
	h.requests = append(h.requests, req)
	if !ok {
		return nil, errors.New("unknown media path")
	}
	return &http.Response{StatusCode: 200, Header: http.Header{}, Body: io.NopCloser(bytes.NewReader(data)), Request: r}, nil
}

func genMedia(a *Area) {
	ctx := context.Background()
	kinds := []struct {
		name string
		t    whatsmeow.MediaType
	}{
		{"image", whatsmeow.MediaImage}, {"video", whatsmeow.MediaVideo}, {"audio", whatsmeow.MediaAudio}, {"document", whatsmeow.MediaDocument},
		{"history", whatsmeow.MediaHistory}, {"app_state", whatsmeow.MediaAppState}, {"group_history", whatsmeow.MediaGroupHistory},
		{"sticker_pack", whatsmeow.MediaStickerPack}, {"link_thumbnail", whatsmeow.MediaLinkThumbnail},
	}
	mediaKey := seed("media-key", 32)
	for _, k := range kinds {
		iv, ck, mk, rk := whatsmeow.ParityMediaKeys(mediaKey, k.t)
		a.add("keys/"+k.name, "media_keys", M{"media_key": hx(mediaKey), "info": k.t}, M{
			"iv": hx(iv), "cipher_key": hx(ck), "mac_key": hx(mk), "ref_key": hx(rk), "mms_type": whatsmeow.ParityMMSType(k.t),
		}, nil)
	}

	encrypt := func(plain []byte, t whatsmeow.MediaType) (file, plainHash, encHash []byte) {
		iv, ck, mk, _ := whatsmeow.ParityMediaKeys(mediaKey, t)
		var buf bytes.Buffer
		plainHash, encHash, _, size, err := cbcutil.EncryptStream(ck, iv, mk, bytes.NewReader(plain), struct{ io.Writer }{&buf})
		must(0, err)
		check(int(size) == buf.Len(), "encrypted size")
		return buf.Bytes(), plainHash, encHash
	}
	host := &mediaHost{files: map[string][]byte{}}
	dev, _ := newDevice("alice", nil, types.EmptyJID)
	cli := newClient(dev)
	cli.SetMediaHTTPClient(&http.Client{Transport: host})
	decrypt := func(name string, file, key []byte, t whatsmeow.MediaType, encHash, plainHash []byte, wantErr bool) {
		host.files["/file"] = clone(file)
		plain, err := guard(func() ([]byte, error) {
			return cli.DangerousInternals().DownloadAndDecrypt(ctx, "https://media.invalid/file", key, t, encHash, plainHash)
		})
		in := M{"file": hx(file), "info": t, "media_key": nil, "file_enc_sha256": nil, "file_sha256": hx(plainHash)}
		if key != nil {
			in["media_key"], in["file_enc_sha256"] = hx(key), hx(encHash)
		}
		a.add("decrypt/"+name, "media_decrypt", in, M{"plaintext": hx(plain)}, err)
		check((err != nil) == wantErr, fmt.Sprintf("media %s: %v", name, err))
	}
	for _, n := range []int{0, 1, 15, 16, 17, 1000, 32768, 65520, 65536} {
		plain := seed("media-plain", n)
		file, ph, eh := encrypt(plain, whatsmeow.MediaImage)
		a.add(fmt.Sprintf("encrypt/len_%d", n), "media_encrypt", M{"media_key": hx(mediaKey), "info": whatsmeow.MediaImage, "plaintext": hx(plain)},
			M{"file": hx(file), "file_sha256": hx(ph), "file_enc_sha256": hx(eh), "file_length": n}, nil)
		if n < 32768 {
			decrypt(fmt.Sprintf("len_%d", n), file, mediaKey, whatsmeow.MediaImage, eh, ph, false)
		}
	}
	for _, k := range kinds[1:] {
		file, ph, eh := encrypt([]byte("invented media"), k.t)
		decrypt("type_"+k.name, file, mediaKey, k.t, eh, ph, false)
	}
	for _, n := range []int{0, 1000, 65519, 65520, 65536, 131050, 200000} {
		plain := seed("video-plain", n)
		file, _, _ := encrypt(plain, whatsmeow.MediaVideo)
		iv, _, mk, _ := whatsmeow.ParityMediaKeys(mediaKey, whatsmeow.MediaVideo)
		a.add(fmt.Sprintf("sidecar/len_%d", n), "media_sidecar", M{"media_key": hx(mediaKey), "info": whatsmeow.MediaVideo, "plaintext": hx(plain)},
			M{"sidecar": hx(must(whatsmeow.ParitySidecar(iv, mk, bytes.NewReader(file))))}, nil)
	}

	plain := seed("media-plain", 100)
	file, ph, eh := encrypt(plain, whatsmeow.MediaImage)
	hash := func(b []byte) []byte { h := sha256.Sum256(b); return h[:] }
	tampered := func(name string, data []byte) {
		decrypt("bad/"+name, data, mediaKey, whatsmeow.MediaImage, hash(data), ph, true)
	}
	decrypt("bad/enc_hash", file, mediaKey, whatsmeow.MediaImage, flip(eh, 0), ph, true)
	decrypt("bad/enc_hash_length", file, mediaKey, whatsmeow.MediaImage, eh[:31], ph, true)
	decrypt("bad/plain_hash", file, mediaKey, whatsmeow.MediaImage, eh, flip(ph, 0), true)
	decrypt("bad/plain_hash_length", file, mediaKey, whatsmeow.MediaImage, eh, ph[:31], true)
	decrypt("bad/media_key", file, flip(mediaKey, 0), whatsmeow.MediaImage, eh, ph, true)
	decrypt("bad/media_type", file, mediaKey, whatsmeow.MediaVideo, eh, ph, true)
	tampered("ciphertext", flip(file, 0))
	tampered("mac", flip(file, -1))
	tampered("truncated", file[:len(file)-1])
	tampered("truncated_block", file[:len(file)-16])
	tampered("only_mac", file[len(file)-10:])
	tampered("empty", nil)
	sealed := func(name string, ciphertext []byte) {
		iv, _, mk, _ := whatsmeow.ParityMediaKeys(mediaKey, whatsmeow.MediaImage)
		data := cat(ciphertext, hmacSum(mk, iv, ciphertext)[:10])
		must(0, whatsmeow.ParityValidateMedia(iv, ciphertext, mk, data[len(ciphertext):]))
		tampered(name, data)
	}
	sealed("partial_block_with_valid_mac", seed("partial", 20))
	iv, ck, _, _ := whatsmeow.ParityMediaKeys(mediaKey, whatsmeow.MediaImage)
	block := must(aes.NewCipher(ck))
	padded := append(make([]byte, 15), 200)
	cipher.NewCBCEncrypter(block, iv).CryptBlocks(padded, padded)
	sealed("padding_with_valid_mac", padded)
	decrypt("unencrypted", plain, nil, whatsmeow.MediaImage, nil, ph, false)
	decrypt("bad/unencrypted_hash", flip(plain, 0), nil, whatsmeow.MediaImage, nil, ph, true)

	genMediaTransfers(a, encrypt)
}

func genMediaTransfers(a *Area, encrypt func([]byte, whatsmeow.MediaType) ([]byte, []byte, []byte)) {
	ctx := context.Background()
	dev, _ := newDevice("alice", nil, types.EmptyJID)
	cli := newClient(dev)
	server := newServer()
	cleanup, err := connect(cli, keyPair("client-ephemeral"), server)
	must(0, err)
	defer cleanup()
	host := &mediaHost{files: map[string][]byte{}, response: []byte(`{"url":"https://media.invalid/v/invented?x=1","direct_path":"/v/invented?x=1","handle":"h1","object_id":"o1"}`)}
	cli.SetMediaHTTPClient(&http.Client{Transport: host})
	conn := waBinary.Node{Tag: "media_conn", Attrs: waBinary.Attrs{"auth": "invented-auth/+=&", "ttl": "3600", "auth_ttl": "7200", "max_buckets": "12"}, Content: []waBinary.Node{
		{Tag: "host", Attrs: waBinary.Attrs{"hostname": "one.media.invalid"}}, {Tag: "host", Attrs: waBinary.Attrs{"hostname": "two.media.invalid"}},
	}}
	served := make(chan struct{})
	go func() {
		defer close(served)
		iq := server.recvNode()
		server.sendNode(waBinary.Node{Tag: "iq", Attrs: waBinary.Attrs{"from": types.ServerJID, "id": iq.Attrs["id"], "type": "result"}, Content: []waBinary.Node{conn}})
	}()
	must(cli.DangerousInternals().RefreshMediaConn(ctx, false))
	<-served

	for _, k := range []struct {
		name string
		t    whatsmeow.MediaType
	}{{"image", whatsmeow.MediaImage}, {"video", whatsmeow.MediaVideo}, {"audio", whatsmeow.MediaAudio}, {"document", whatsmeow.MediaDocument}} {
		plain := seed("upload-"+k.name, 90)
		var resp whatsmeow.UploadResponse
		random := withRandom("upload-"+k.name, func() { resp, err = cli.Upload(ctx, clone(plain), k.t) })
		must(0, err)
		req := host.requests[len(host.requests)-1]
		a.add("upload/"+k.name, "media_upload", M{"media_conn": nodeJSON(conn), "info": k.t, "plaintext": hx(plain), "media_key": hx(random[:32]), "response": string(host.response)}, M{
			"request": req, "url": resp.URL, "direct_path": resp.DirectPath, "file_sha256": hx(resp.FileSHA256), "file_enc_sha256": hx(resp.FileEncSHA256),
			"file_length": resp.FileLength, "sidecar": hx(resp.StreamingSidecar),
		}, nil)
	}
	key := seed("media-key", 32)
	for _, k := range []struct {
		name, path string
		t          whatsmeow.MediaType
	}{{"image", "/v/t62/invented?ccb=1&oh=2", whatsmeow.MediaImage}, {"history", "/v/history?x=1", whatsmeow.MediaHistory}, {"app_state", "/v/state?x=1", whatsmeow.MediaAppState}} {
		file, ph, eh := encrypt([]byte("invented "+k.name), k.t)
		path, _, _ := bytes.Cut([]byte(k.path), []byte("?"))
		host.files[string(path)] = file
		data := must(cli.DownloadMediaWithPath(ctx, k.path, eh, ph, key, k.t, "", false))
		a.add("download/"+k.name, "media_download", M{
			"media_conn": nodeJSON(conn), "direct_path": k.path, "info": k.t, "media_key": hx(key), "file_enc_sha256": hx(eh), "file_sha256": hx(ph), "response": hx(file),
		}, M{"request": host.requests[len(host.requests)-1], "plaintext": hx(data)}, nil)
	}
	_, err = cli.DownloadMediaWithPath(ctx, "v/no-slash", nil, nil, key, whatsmeow.MediaImage, "", false)
	a.add("download/bad/path_without_slash", "media_download", M{"media_conn": nodeJSON(conn), "direct_path": "v/no-slash", "info": whatsmeow.MediaImage}, nil, err)
	a.wantErr("download/bad/path_without_slash")
}
