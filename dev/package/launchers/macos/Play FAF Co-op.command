#!/bin/sh
# Starts the engine on FAF co-op (--game-type faf-coop-campaigns): the app beside this file,
# else the installed one. Extra options pass through.
app="$(dirname "$0")/RTS Core Engine.app"
if [ -d "$app" ]; then
    open -n "$app" --args --game-type faf-coop-campaigns "$@"
else
    open -n -a "RTS Core Engine" --args --game-type faf-coop-campaigns "$@"
fi
