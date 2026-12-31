package appstate

import "go.mau.fi/whatsmeow/proto/waServerSync"

func ParityExpandKeys(data []byte) ExpandedAppStateKeys { return expandAppStateKeys(data) }

func (hs *HashState) ParitySnapshotMAC(name WAPatchName, key []byte) []byte {
	return hs.generateSnapshotMAC(name, key)
}

func ParityPatchMAC(patch *waServerSync.SyncdPatch, name WAPatchName, key []byte, version uint64) []byte {
	return generatePatchMAC(patch, name, key, version)
}

func ParityContentMAC(op waServerSync.SyncdMutation_SyncdOperation, data, keyID, key []byte) []byte {
	return generateContentMAC(op, data, keyID, key)
}
