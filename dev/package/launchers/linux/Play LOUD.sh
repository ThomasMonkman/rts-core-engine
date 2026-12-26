#!/bin/sh
# Starts the engine on LOUD (--game-type loud). Extra options pass through.
exec "$(dirname "$0")/rts-core-engine" --game-type loud "$@"
