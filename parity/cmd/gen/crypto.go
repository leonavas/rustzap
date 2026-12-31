package main

import (
	"crypto/aes"
	"crypto/cipher"
	"crypto/hmac"
	"crypto/md5"
	"crypto/sha256"
	"crypto/sha512"
	"errors"
	"fmt"

	"go.mau.fi/libsignal/ecc"
	"golang.org/x/crypto/curve25519"
	"golang.org/x/crypto/pbkdf2"

	"go.mau.fi/whatsmeow/util/cbcutil"
	"go.mau.fi/whatsmeow/util/gcmutil"
	"go.mau.fi/whatsmeow/util/hkdfutil"
)

func init() { generators = append(generators, generator{"crypto", genCrypto}) }

func hmacSum(key []byte, parts ...[]byte) []byte {
	h := hmac.New(sha256.New, key)
	for _, p := range parts {
		h.Write(p)
	}
	return h.Sum(nil)
}

func genCrypto(a *Area) {
	hash := func(name string, data []byte) {
		s256, s512, m5 := sha256.Sum256(data), sha512.Sum512(data), md5.Sum(data)
		a.add("sha256/"+name, "sha256", M{"data": hx(data)}, M{"digest": hx(s256[:])}, nil)
		a.add("sha512/"+name, "sha512", M{"data": hx(data)}, M{"digest": hx(s512[:])}, nil)
		a.add("md5/"+name, "md5", M{"data": hx(data)}, M{"digest": hx(m5[:])}, nil)
	}
	for _, n := range []int{0, 1, 55, 56, 64, 111, 112, 128, 1000} {
		hash(fmt.Sprintf("len_%d", n), seed("hash", n))
	}

	for _, k := range []int{0, 1, 32, 64, 65, 128, 129} {
		key, data := seed("hmac-key", k), seed("hmac-data", 77)
		h512 := hmac.New(sha512.New, key)
		h512.Write(data)
		a.add(fmt.Sprintf("hmac_sha256/key_%d", k), "hmac_sha256", M{"key": hx(key), "data": hx(data)}, M{"mac": hx(hmacSum(key, data))}, nil)
		a.add(fmt.Sprintf("hmac_sha512/key_%d", k), "hmac_sha512", M{"key": hx(key), "data": hx(data)}, M{"mac": hx(h512.Sum(nil))}, nil)
	}
	a.add("hmac_sha256/empty_data", "hmac_sha256", M{"key": hx(seed("hmac-key", 32)), "data": ""}, M{"mac": hx(hmacSum(seed("hmac-key", 32)))}, nil)

	hkdf := func(name string, key, salt, info []byte, n uint8) {
		a.add("hkdf/"+name, "hkdf_sha256", M{"key": hx(key), "salt": hx(salt), "info": hx(info), "length": n},
			M{"okm": hx(hkdfutil.SHA256(key, salt, info, n))}, nil)
	}
	ikm := seed("hkdf", 32)
	hkdf("no_salt", ikm, nil, []byte("parity info"), 32)
	hkdf("salt", ikm, seed("hkdf-salt", 32), []byte("parity info"), 32)
	hkdf("salt_long", ikm, seed("hkdf-salt", 100), []byte("parity info"), 32)
	hkdf("empty_key", nil, seed("hkdf-salt", 32), nil, 64)
	hkdf("media_112", ikm, nil, []byte("WhatsApp Image Keys"), 112)
	hkdf("lthash_128", ikm, nil, []byte("WhatsApp Patch Integrity"), 128)
	hkdf("app_state_160", ikm, nil, []byte("WhatsApp Mutation Keys"), 160)
	for _, n := range []uint8{1, 31, 33, 255} {
		hkdf(fmt.Sprintf("length_%d", n), ikm, seed("hkdf-salt", 16), []byte("x"), n)
	}

	gkey, giv, gaad := seed("gcm-key", 32), seed("gcm-iv", 12), seed("gcm-aad", 45)
	for _, n := range []int{0, 1, 15, 16, 17, 300} {
		pt := seed("gcm-pt", n)
		for _, aad := range [][]byte{nil, gaad} {
			ct := must(gcmutil.Encrypt(gkey, giv, pt, aad))
			name := fmt.Sprintf("len_%d_aad_%d", n, len(aad))
			a.add("aes_gcm/encrypt/"+name, "aes_gcm_encrypt", M{"key": hx(gkey), "iv": hx(giv), "aad": hx(aad), "plaintext": hx(pt)}, M{"ciphertext": hx(ct)}, nil)
			a.add("aes_gcm/decrypt/"+name, "aes_gcm_decrypt", M{"key": hx(gkey), "iv": hx(giv), "aad": hx(aad), "ciphertext": hx(ct)}, M{"plaintext": hx(must(gcmutil.Decrypt(gkey, giv, ct, aad)))}, nil)
		}
	}
	gct := must(gcmutil.Encrypt(gkey, giv, seed("gcm-pt", 40), gaad))
	for _, b := range []struct {
		name             string
		key, iv, ct, aad []byte
	}{
		{"bad_tag", gkey, giv, flip(gct, -1), gaad}, {"bad_ciphertext", gkey, giv, flip(gct, 0), gaad},
		{"bad_aad", gkey, giv, gct, flip(gaad, 0)}, {"missing_aad", gkey, giv, gct, nil},
		{"bad_iv", gkey, flip(giv, 0), gct, gaad}, {"bad_key", flip(gkey, 0), giv, gct, gaad},
		{"truncated", gkey, giv, gct[:len(gct)-1], gaad}, {"shorter_than_tag", gkey, giv, gct[:15], gaad},
		{"empty", gkey, giv, nil, gaad}, {"key_length_31", gkey[:31], giv, gct, gaad}, {"iv_length_11", gkey, giv[:11], gct, gaad},
	} {
		pt, err := guard(func() ([]byte, error) { return gcmutil.Decrypt(b.key, b.iv, b.ct, b.aad) })
		a.add("aes_gcm/bad/"+b.name, "aes_gcm_decrypt", M{"key": hx(b.key), "iv": hx(b.iv), "aad": hx(b.aad), "ciphertext": hx(b.ct)}, M{"plaintext": hx(pt)}, err)
		a.wantErr("aes_gcm/bad/" + b.name)
	}

	ckey, civ := seed("cbc-key", 32), seed("cbc-iv", 16)
	for _, n := range []int{0, 1, 15, 16, 17, 32, 100} {
		pt := seed("cbc-pt", n)
		ct := must(cbcutil.Encrypt(ckey, civ, clone(pt)))
		a.add(fmt.Sprintf("aes_cbc/encrypt/len_%d", n), "aes_cbc_encrypt", M{"key": hx(ckey), "iv": hx(civ), "plaintext": hx(pt)}, M{"ciphertext": hx(ct)}, nil)
		a.add(fmt.Sprintf("aes_cbc/decrypt/len_%d", n), "aes_cbc_decrypt", M{"key": hx(ckey), "iv": hx(civ), "ciphertext": hx(ct)}, M{"plaintext": hx(must(cbcutil.Decrypt(ckey, civ, clone(ct))))}, nil)
	}
	block := must(aes.NewCipher(ckey))
	rawCBC := func(pt []byte) []byte {
		out := make([]byte, len(pt))
		cipher.NewCBCEncrypter(block, civ).CryptBlocks(out, pt)
		return out
	}
	cct := must(cbcutil.Encrypt(ckey, civ, seed("cbc-pt", 40)))
	for _, b := range []struct {
		name string
		ct   []byte
		fail bool
	}{
		{"empty", nil, true}, {"partial_block", cct[:len(cct)-1], true},
		{"padding_larger_than_data", rawCBC(append(make([]byte, 15), 17)), true},
		{"padding_255", rawCBC(append(make([]byte, 31), 255)), true},
		{"padding_zero_kept", rawCBC(make([]byte, 16)), false},
		{"padding_bytes_not_checked", rawCBC(append(seed("cbc-pad", 15), 4)), false},
		{"padding_two_blocks", rawCBC(append(seed("cbc-pad", 31), 20)), false},
	} {
		pt, err := guard(func() ([]byte, error) { return cbcutil.Decrypt(ckey, civ, clone(b.ct)) })
		a.add("aes_cbc/edge/"+b.name, "aes_cbc_decrypt", M{"key": hx(ckey), "iv": hx(civ), "ciphertext": hx(b.ct)}, M{"plaintext": hx(pt)}, err)
		check((err != nil) == b.fail, "cbc edge "+b.name)
	}

	ctr := func(name string, iv, data []byte) {
		out := make([]byte, len(data))
		cipher.NewCTR(block, iv).XORKeyStream(out, data)
		a.add("aes_ctr/"+name, "aes_ctr", M{"key": hx(ckey), "iv": hx(iv), "data": hx(data)}, M{"output": hx(out)}, nil)
	}
	for _, n := range []int{1, 16, 32, 33, 100} {
		ctr(fmt.Sprintf("len_%d", n), civ, seed("ctr", n))
	}
	full := seed("ctr-ff", 16)
	for i := range full {
		full[i] = 0xff
	}
	ctr("counter_wrap", full, seed("ctr", 48))

	for i := range 6 {
		kp := keyPair(fmt.Sprintf("x25519-%d", i))
		peer := keyPair(fmt.Sprintf("x25519-peer-%d", i))
		a.add(fmt.Sprintf("x25519/public/%d", i), "x25519_public", M{"private": hx(kp.Priv[:])}, M{"public": hx(kp.Pub[:])}, nil)
		a.add(fmt.Sprintf("x25519/shared/%d", i), "x25519", M{"private": hx(kp.Priv[:]), "public": hx(peer.Pub[:])}, M{"shared": hx(must(curve25519.X25519(kp.Priv[:], peer.Pub[:])))}, nil)
	}
	unclamped := seed("x25519-unclamped", 32)
	unclamped[0] |= 7
	unclamped[31] |= 128
	peer := keyPair("x25519-peer-0")
	highBit := clone(peer.Pub[:])
	highBit[31] |= 128
	one := append([]byte{1}, make([]byte, 31)...)
	for _, c := range []struct {
		name      string
		priv, pub []byte
		fail      bool
	}{
		{"unclamped_private", unclamped, peer.Pub[:], false},
		{"public_high_bit_ignored", unclamped, highBit, false},
		{"public_zero", unclamped, make([]byte, 32), true},
		{"public_one", unclamped, one, true},
		{"public_short", unclamped, peer.Pub[:31], true},
		{"private_short", unclamped[:31], peer.Pub[:], true},
	} {
		out, err := curve25519.X25519(c.priv, c.pub)
		a.add("x25519/edge/"+c.name, "x25519", M{"private": hx(c.priv), "public": hx(c.pub)}, M{"shared": hx(out)}, err)
		check((err != nil) == c.fail, "x25519 edge "+c.name)
	}

	verify := func(name string, pub [32]byte, msg []byte, sig [64]byte) bool {
		ok := ecc.VerifySignature(ecc.NewDjbECPublicKey(pub), msg, sig)
		var err error
		if !ok {
			err = errors.New("signature rejected")
		}
		a.add("xeddsa/verify/"+name, "xeddsa_verify", M{"public": hx(pub[:]), "message": hx(msg), "signature": hx(sig[:])}, M{"valid": true}, err)
		return ok
	}
	for i := range 12 {
		kp := keyPair(fmt.Sprintf("xeddsa-%d", i))
		msg := seed(fmt.Sprintf("xeddsa-msg-%d", i), i*17)
		var sig [64]byte
		random := withRandom(fmt.Sprintf("xeddsa-%d", i), func() { sig = ecc.CalculateSignature(ecc.NewDjbECPrivateKey(*kp.Priv), msg) })
		a.add(fmt.Sprintf("xeddsa/sign/%d", i), "xeddsa_sign", M{"private": hx(kp.Priv[:]), "message": hx(msg), "random": hx(random)}, M{"signature": hx(sig[:])}, nil)
		check(verify(fmt.Sprintf("valid_%d", i), *kp.Pub, msg, sig), "xeddsa valid")
	}
	kp := keyPair("xeddsa-0")
	msg := seed("xeddsa-msg", 50)
	sig := ecc.CalculateSignature(ecc.NewDjbECPrivateKey(*kp.Priv), msg)
	bad := func(name string, pub [32]byte, m []byte, s [64]byte) {
		check(!verify(name, pub, m, s), "xeddsa accepted "+name)
	}
	bad("bad_r", *kp.Pub, msg, [64]byte(flip(sig[:], 0)))
	bad("bad_s", *kp.Pub, msg, [64]byte(flip(sig[:], 32)))
	bad("bad_message", *kp.Pub, flip(msg, 0), sig)
	bad("message_truncated", *kp.Pub, msg[:49], sig)
	bad("other_key", *keyPair("xeddsa-1").Pub, msg, sig)
	bad("zero_signature", *kp.Pub, msg, [64]byte{})
	signBit := sig
	signBit[63] ^= 0x80
	verify("sign_bit_flipped", *kp.Pub, msg, signBit)
	highS := sig
	highS[63] |= 0x60
	verify("s_high_bits_set", *kp.Pub, msg, highS)
	pubHigh := *kp.Pub
	pubHigh[31] |= 0x80
	verify("public_high_bit_set", pubHigh, msg, sig)
	order := []byte{0xed, 0xd3, 0xf5, 0x5c, 0x1a, 0x63, 0x12, 0x58, 0xd6, 0x9c, 0xf7, 0xa2, 0xde, 0xf9, 0xde, 0x14, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x10}
	malleable := sig
	malleable[63] &= 0x7f
	carry := 0
	for i := range 32 {
		carry += int(malleable[32+i]) + int(order[i])
		malleable[32+i] = byte(carry)
		carry >>= 8
	}
	malleable[63] |= sig[63] & 0x80
	verify("s_plus_group_order", *kp.Pub, msg, malleable)

	pbk := func(name string, pass, salt []byte, iter, n int) {
		a.add("pbkdf2/"+name, "pbkdf2_sha256", M{"password": hx(pass), "salt": hx(salt), "iterations": iter, "length": n},
			M{"key": hx(pbkdf2.Key(pass, salt, iter, n, sha256.New))}, nil)
	}
	pbk("one_iteration", []byte("ABCD1234"), seed("pbkdf2", 32), 1, 32)
	pbk("two_blocks", []byte("ABCD1234"), seed("pbkdf2", 32), 1000, 48)
	pbk("link_code", []byte("ABCD1234"), seed("pbkdf2", 32), 2<<16, 32)
}

func linkCrypt(code string, salt, iv, data []byte) []byte {
	block := must(aes.NewCipher(pbkdf2.Key([]byte(code), salt, 2<<16, 32, sha256.New)))
	out := make([]byte, len(data))
	cipher.NewCTR(block, iv).XORKeyStream(out, data)
	return out
}

func clampedPrivate(random []byte) []byte {
	out := clone(random)
	out[0] &= 248
	out[31] &= 127
	out[31] |= 64
	return out
}
