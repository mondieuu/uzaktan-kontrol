@echo off
rem Yerel ag / Tailscale icin baslatir (tunel yok, tum ag arayuzlerinde dinler).
title Uzaktan Kontrol (ag)
cd /d "%~dp0"
uzaktan-kontrol.exe --lan
echo.
pause
