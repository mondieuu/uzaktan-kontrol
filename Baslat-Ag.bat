@echo off
rem Yerel ag / Tailscale icin baslatir (tunel yok, tum ag arayuzlerinde dinler).
title Uzaktan Kontrol (ag)
cd /d "%~dp0"
"%~dp0uzaktan-kontrol.exe" --lan
echo.
pause
