package socket

import (
	"context"

	waLog "go.mau.fi/whatsmeow/util/log"
)

func (nh *NoiseHandshake) ParityState() (hash, salt []byte, counter uint32) {
	return append([]byte{}, nh.hash...), append([]byte{}, nh.salt...), nh.counter
}

func (nh *NoiseHandshake) ParityFinalKeys() (write, read []byte, err error) {
	return nh.extractAndExpand(nh.salt, nil)
}

func ParityIV(counter uint32) []byte { return generateIV(counter) }

func ParitySplit(chunks [][]byte) (frames [][]byte) {
	fs := &FrameSocket{log: waLog.Noop, Frames: make(chan []byte, 1024), cancelCtx: context.Background()}
	for _, chunk := range chunks {
		fs.processData(append([]byte{}, chunk...))
	}
	close(fs.Frames)
	for frame := range fs.Frames {
		frames = append(frames, frame)
	}
	return
}
