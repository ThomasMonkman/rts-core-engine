@echo off
rem Starts the engine on FAF (--game-type faf). Extra options pass through.
start "" "%~dp0rts-core-engine.exe" --game-type faf %*
