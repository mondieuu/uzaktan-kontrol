@echo off
rem Kaynak koddan yeniden derler ve exe'yi bu klasore kopyalar.
rem Derleme ciktisi kisa bir yola yazilir (Windows'un 260 karakter yol siniri icin).
cd /d "%~dp0"
set CARGO_TARGET_DIR=%LOCALAPPDATA%\uk-derleme
cargo build --release
if errorlevel 1 goto :hata
copy /y "%CARGO_TARGET_DIR%\release\uzaktan-kontrol.exe" "%~dp0uzaktan-kontrol.exe"
echo Tamam.
goto :son
:hata
echo Derleme basarisiz.
:son
pause
