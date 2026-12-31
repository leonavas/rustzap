package whatsmeow

import (
	"io"

	waBinary "go.mau.fi/whatsmeow/binary"
	"go.mau.fi/whatsmeow/proto/waAdv"
	"go.mau.fi/whatsmeow/types"
	"go.mau.fi/whatsmeow/types/events"
	"go.mau.fi/whatsmeow/util/keys"
)

func ParityVerifyServerCert(cert, static []byte) error { return verifyServerCert(cert, static) }

func ParityVerifyAccountSignature(id *waAdv.ADVSignedDeviceIdentity, ikp *keys.KeyPair, hosted bool) bool {
	return verifyAccountSignature(id, ikp, hosted)
}

func ParityGenerateDeviceSignature(id *waAdv.ADVSignedDeviceIdentity, ikp *keys.KeyPair) []byte {
	return generateDeviceSignature(id, ikp)[:]
}

func ParityCompanionEphemeral() (priv, wrapped []byte, code string) {
	kp, wrapped, code := generateCompanionEphemeralKey()
	return kp.Priv[:], wrapped, code
}

func ParityMediaKeys(mediaKey []byte, appInfo MediaType) (iv, cipherKey, macKey, refKey []byte) {
	return getMediaKeys(mediaKey, appInfo)
}

func ParityValidateMedia(iv, file, macKey, mac []byte) error {
	return validateMedia(iv, file, macKey, mac)
}

func ParitySidecar(iv, macKey []byte, encrypted io.Reader) ([]byte, error) {
	return makeStreamingSidecar(iv, macKey, encrypted)
}

func ParityMMSType(t MediaType) string { return mediaTypeToMMSType[t] }

func ParityPad(plaintext []byte) []byte { return padMessage(plaintext) }

func ParityUnpad(plaintext []byte, version int) ([]byte, error) {
	return unpadMessage(plaintext, version)
}

func ParityParticipantHash(jids []types.JID) string { return participantListHashV2(jids) }

func ParityMsgSecretKey(useCase MsgSecretType, modSender types.JID, id string, origSender types.JID, secret []byte) (key, aad []byte) {
	return generateMsgSecretKey(useCase, modSender, id, origSender, secret)
}

func ParityBotHKDF(secret []byte) []byte { return applyBotMessageHKDF(secret) }

func ParityReportingContent(msg []byte) []byte { return getReportingToken(msg) }

func ParityRetryKey(mediaKey []byte) []byte { return getMediaRetryKey(mediaKey) }

func ParityEncryptRetryReceipt(id string, mediaKey []byte) (ciphertext, iv []byte, err error) {
	return encryptMediaRetryReceipt(id, mediaKey)
}

func ParityParseRetry(node *waBinary.Node) (*events.MediaRetry, error) {
	return parseMediaRetryNotification(node)
}
