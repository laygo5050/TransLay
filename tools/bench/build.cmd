@echo off
setlocal EnableExtensions

rem Build popup_bench.exe into out\. Works from any working directory.
rem Kept ASCII-only: the system code page is GBK (936), so UTF-8 text would print garbled.
cd /d "%~dp0"

rem Call vcvars only if cl is not already on PATH. Find Visual Studio with vswhere,
rem falling back to D:\VS\BuildTools. No parentheses blocks here: "(x86)" in the path breaks them.
where cl >nul 2>&1
if not errorlevel 1 goto build
set "VSWHERE=%ProgramFiles(x86)%\Microsoft Visual Studio\Installer\vswhere.exe"
set "VCVARS=D:\VS\BuildTools\VC\Auxiliary\Build\vcvars64.bat"
if exist "%VSWHERE%" for /f "usebackq delims=" %%i in (`"%VSWHERE%" -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath`) do set "VCVARS=%%i\VC\Auxiliary\Build\vcvars64.bat"
echo cl not found, calling %VCVARS%
call "%VCVARS%"
if errorlevel 1 goto novc
cd /d "%~dp0"
goto build
:novc
echo vcvars64.bat failed
exit /b 1
:build

if not exist "out\" mkdir "out"

cl /O2 /EHsc /std:c++17 /Fo"out\popup_bench.obj" /Fe"out\popup_bench.exe" /Fd"out\popup_bench.pdb" popup_bench.cpp
if errorlevel 1 (
    echo FAILED: popup_bench.cpp
    exit /b 1
)

exit /b 0
