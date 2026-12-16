@echo off
rem Starts the engine on Base Game (--game-type base). Extra options pass through.
start "" "%~dp0rts-core-engine.exe" --game-type base %*
