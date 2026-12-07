@echo off
rem ???????????????????
setlocal EnableExtensions
set REPO=%~dp0..
set GAME=%GAME_DIR%
if "%GAME%"=="" set GAME=D:\AAA\GTA6\_dl\larp

if not exist "%GAME%\bin\shvi\plugins" ( echo Game folder not found: %GAME% & exit /b 1 )

echo [check] the binary must contain the co-op features
powershell -ExecutionPolicy Bypass -File "%REPO%\tools\check-strings.ps1" -Path "%REPO%\src\coop-plugin\target\release\coop.dll" || goto fail

echo coop.asi  -> %GAME%\bin\shvi\plugins
del /q "%GAME%\bin\shvi\plugins\coop.asi.new" 2>nul
copy /y "%REPO%\src\coop-plugin\target\release\coop.dll" "%GAME%\bin\shvi\plugins\coop.asi" >nul || goto fail

echo CoopBody.asi -> %GAME%\mods
if not exist "%GAME%\mods" mkdir "%GAME%\mods"
copy /y "%REPO%\src\coopbody\CoopBody.asi" "%GAME%\mods\CoopBody.asi" >nul || goto fail
if not exist "%GAME%\mods\CoopBody.model" echo 0x32EDCFD0174003E8> "%GAME%\mods\CoopBody.model"

powershell -ExecutionPolicy Bypass -File "%REPO%\tools\check-strings.ps1" -Kind body -Path "%REPO%\src\coopbody\CoopBody.asi" || goto fail
echo Done. Start the game with Play-Larp-2x.cmd
exit /b 0
:fail
echo Deploy failed (is the game still running?)
exit /b 1
