@echo off
rem Yeni surum yayinlar:  Yayinla.bat 1.2.0
rem Surum numarasini gunceller, degisiklikleri GitHub'a gonderir ve etiketi atar.
rem GitHub birkac dakika icinde exe ve apk'yi derleyip yayinlar; bilgisayardaki
rem program ve telefondaki uygulama bir sonraki acilista kendini gunceller.
setlocal
cd /d "%~dp0"
if "%~1"=="" (
  echo Kullanim: Yayinla.bat 1.2.0
  goto :son
)
set SURUM=%~1
powershell -NoProfile -Command "$p='Cargo.toml'; $t=[IO.File]::ReadAllText($p); $t=[regex]::Replace($t,'(?m)^version = \".*?\"','version = \"%SURUM%\"',1); [IO.File]::WriteAllText($p,$t,(New-Object Text.UTF8Encoding $false))"
if errorlevel 1 goto :hata
cargo metadata --format-version 1 >nul
if errorlevel 1 goto :hata
git add -A
git commit -m "Surum %SURUM%"
git tag v%SURUM%
if errorlevel 1 goto :hata
git push origin HEAD
if errorlevel 1 goto :hata
git push origin v%SURUM%
if errorlevel 1 goto :hata
echo.
echo v%SURUM% gonderildi. Derleme durumu: https://github.com/mondieuu/uzaktan-kontrol/actions
goto :son
:hata
echo Bir adim basarisiz oldu.
:son
pause
