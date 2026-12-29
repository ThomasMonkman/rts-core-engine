@echo off
rem Installs RTS Core Engine with a double-click: runs install.ps1 from the newest release.
powershell -NoProfile -ExecutionPolicy Bypass -Command "irm https://github.com/ThomasMonkman/rts-core-engine/releases/latest/download/install.ps1 | iex"
pause
