@echo off
setlocal EnableExtensions

rem Build popup_bench.exe into out\. Works from any working directory.
rem Kept ASCII-only: the system code page is GBK (936), so UTF-8 text would print garbled.
cd /d "%~dp0"

rem Call vcvars only if cl is not already on PATH.
where cl >nul 2>&1
if errorlevel 1 (
    echo cl not found, calling vcvars64.bat
    call "D:\VS\BuildTools\VC\Auxiliary\Build\vcvars64.bat"
    if errorlevel 1 (
        echo vcvars64.bat failed
        exit /b 1
    )
    cd /d "%~dp0"
)

if not exist "out\" mkdir "out"

cl /O2 /EHsc /std:c++17 /Fo"out\popup_bench.obj" /Fe"out\popup_bench.exe" /Fd"out\popup_bench.pdb" popup_bench.cpp
if errorlevel 1 (
    echo FAILED: popup_bench.cpp
    exit /b 1
)

exit /b 0
