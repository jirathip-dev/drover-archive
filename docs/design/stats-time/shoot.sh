#!/bin/sh
set -eu
: "${BLOCKS_WEB:?set BLOCKS_WEB to a checkout of blocks web/ at the drover pin, with its node_modules}"
exec node --no-warnings "$BLOCKS_WEB/shot/cli.ts" "$@"
