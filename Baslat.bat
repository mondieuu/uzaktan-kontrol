@echo off
rem Tailscale uzerinden erisim icin baslatir (yalnizca Tailscale adresinde dinler).
rem Ilk calistirmada parola belirlemeniz istenir.
title Uzaktan Kontrol
cd /d "%~dp0"
"%~dp0uzaktan-kontrol.exe" --tailscale
echo.
pause
