#!/bin/sh
# Starts the engine on Base Game (--game-type base). Extra options pass through.
exec "$(dirname "$0")/rts-core-engine" --game-type base "$@"
