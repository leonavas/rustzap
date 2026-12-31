#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
./overlay.sh
go run -overlay build/gen.json ./cmd/gen "$@"
