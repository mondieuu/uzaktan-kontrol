@echo off
rem Alternatif: Cloudflare hizli tuneli ile baslatir (cloudflared kurulu olmali).
title Uzaktan Kontrol (tunel)
cd /d "%~dp0"
uzaktan-kontrol.exe --tunnel
echo.
pause
