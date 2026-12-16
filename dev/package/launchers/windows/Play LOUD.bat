@echo off
rem Starts the engine on LOUD (--game-type loud). Extra options pass through.
start "" "%~dp0rts-core-engine.exe" --game-type loud %*
