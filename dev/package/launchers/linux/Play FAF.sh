#!/bin/sh
# Starts the engine on FAF (--game-type faf). Extra options pass through.
exec "$(dirname "$0")/rts-core-engine" --game-type faf "$@"
