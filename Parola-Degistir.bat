@echo off
rem Parolayi belirler / degistirir. Tum cihazlardaki oturumlar kapanir.
title Uzaktan Kontrol - Parola
cd /d "%~dp0"
uzaktan-kontrol.exe --setup
echo.
pause
