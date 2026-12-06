@echo off
rem ???????coop.asi?Rust?? CoopBody.asi?ViceHook?
setlocal EnableExtensions
set REPO=%~dp0..
set VICEHOOK=%VICEHOOK_SDK%
if "%VICEHOOK%"=="" set VICEHOOK=D:\AAA\GTA6\_src\vicehook

echo [1/2] coop.asi (Rust)
cargo build --release --manifest-path "%REPO%\src\coop-plugin\Cargo.toml" || goto fail

echo [check] coop.dll must contain the co-op features
powershell -ExecutionPolicy Bypass -File "%REPO%\tools\check-strings.ps1" -Path "%REPO%\src\coop-plugin\target\release\coop.dll" || goto fail

echo [2/2] CoopBody.asi (ViceHook)
set VCVARS=C:\Program Files\Microsoft Visual Studio\2022\Community\VC\Auxiliary\Build\vcvars64.bat
if not exist "%VCVARS%" (
  echo Visual Studio's vcvars64.bat was not found; edit VCVARS in this file.
  goto fail
)
call "%VCVARS%" >nul
pushd "%REPO%\src\coopbody"
cl /nologo /LD /O2 /std:c++17 /EHsc /EHa /DNOMINMAX /DWIN32_LEAN_AND_MEAN ^
   /I "%VICEHOOK%\sdk\inc" coopbody.cpp /Fe:CoopBody.asi ^
   /link "%VICEHOOK%\build_manual\ViceHook.lib" ws2_32.lib psapi.lib user32.lib || (popd & goto fail)
popd
powershell -ExecutionPolicy Bypass -File "%REPO%\tools\check-strings.ps1" -Kind body -Path "%REPO%\src\coopbody\CoopBody.asi" || (popd & goto fail)
echo Built: src\coop-plugin\target\release\coop.dll, src\coopbody\CoopBody.asi
exit /b 0
:fail
echo Build failed.
exit /b 1
