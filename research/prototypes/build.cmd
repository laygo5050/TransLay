@echo off
setlocal EnableExtensions

rem Build the three C++ prototypes into out\. Works from any working directory.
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

cl /O2 /EHsc /std:c++17 /Fo"out\proto.obj" /Fe"out\proto.exe" /Fd"out\proto.pdb" proto.cpp
if errorlevel 1 (
    echo FAILED: proto.cpp
    exit /b 1
)

cl /O2 /EHsc /std:c++17 /Fo"out\measure.obj" /Fe"out\measure.exe" /Fd"out\measure.pdb" measure.cpp
if errorlevel 1 (
    echo FAILED: measure.cpp
    exit /b 1
)

cl /O2 /Fo"out\hooktest.obj" /Fe"out\hooktest.exe" /Fd"out\hooktest.pdb" hooktest.cpp
if errorlevel 1 (
    echo FAILED: hooktest.cpp
    exit /b 1
)

exit /b 0
