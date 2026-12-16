@echo off
rem Starts the engine on FAF co-op (--game-type faf-coop-campaigns). Extra options pass through.
start "" "%~dp0rts-core-engine.exe" --game-type faf-coop-campaigns %*
