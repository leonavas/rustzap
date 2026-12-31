#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
root=$PWD
ref=$root/build/whatsmeow
commit=64f7de68a738bd9960b30bad8072fb460454f478
mkdir -p build
if [ ! -d "$ref" ]; then
	git clone -q --filter=blob:none --no-checkout https://github.com/tulir/whatsmeow "$ref"
	git -C "$ref" checkout -q "$commit"
fi
if [ "$(git -C "$ref" rev-parse HEAD)" != "$commit" ]; then
	echo "$ref is not at $commit" >&2
	exit 1
fi

python3 -I - "$ref/binary/encoder.go" build/encoder.go <<'PY'
import sys
src = open(sys.argv[1]).read()
old = "\tfor key, val := range attributes {\n"
assert src.count(old) == 1
src = src.replace(old, "\tkeys := slices.Sorted(maps.Keys(attributes))\n\tfor _, key := range keys {\n\t\tval := attributes[key]\n")
src = src.replace('import (\n\t"fmt"\n', 'import (\n\t"fmt"\n\t"maps"\n\t"slices"\n')
open(sys.argv[2], "w").write(src)
PY

exports="\"$ref/zz_parity.go\": \"$root/overlay/whatsmeow_parity.go\",
\"$ref/socket/zz_parity.go\": \"$root/overlay/socket_parity.go\",
\"$ref/appstate/zz_parity.go\": \"$root/overlay/appstate_parity.go\""
echo "{\"Replace\":{$exports}}" > build/bench.json
echo "{\"Replace\":{$exports, \"$ref/binary/encoder.go\": \"$root/build/encoder.go\"}}" > build/gen.json
