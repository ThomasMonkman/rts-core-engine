#!/bin/sh
# Starts the engine on Base Game (--game-type base): the app beside this file,
# else the installed one. Extra options pass through.
app="$(dirname "$0")/RTS Core Engine.app"
if [ -d "$app" ]; then
    open -n "$app" --args --game-type base "$@"
else
    open -n -a "RTS Core Engine" --args --game-type base "$@"
fi
