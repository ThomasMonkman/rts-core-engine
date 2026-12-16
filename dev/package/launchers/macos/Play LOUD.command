#!/bin/sh
# Starts the engine on LOUD (--game-type loud): the app beside this file,
# else the installed one. Extra options pass through.
app="$(dirname "$0")/RTS Core Engine.app"
if [ -d "$app" ]; then
    open -n "$app" --args --game-type loud "$@"
else
    open -n -a "RTS Core Engine" --args --game-type loud "$@"
fi
