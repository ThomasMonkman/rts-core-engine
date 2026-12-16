#!/bin/sh
# Starts the engine on FAF co-op (--game-type faf-coop-campaigns). Extra options pass through.
exec "$(dirname "$0")/rts-core-engine" --game-type faf-coop-campaigns "$@"
