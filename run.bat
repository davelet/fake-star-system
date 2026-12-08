@echo off
rem fake star system - double-click to build & launch (release)
cd /d "%~dp0"

if not exist "Cargo.toml" (
    echo [error] Cargo.toml not found. Put this script in the project root.
    pause
    exit /b 1
)

where cargo >nul 2>nul
if errorlevel 1 (
    echo [error] cargo not found in PATH. Install Rust first: https://rustup.rs
    pause
    exit /b 1
)

rem already running? bring it to front instead of launching a second copy
tasklist /FI "IMAGENAME eq fake-star-system.exe" 2>nul | findstr /I "fake-star-system.exe" >nul
if not errorlevel 1 (
    echo [info] fake star system is already running.
    exit /b 0
)

echo [info] building release ...
cargo build --release
if errorlevel 1 (
    echo [error] build failed. See messages above.
    pause
    exit /b 1
)

rem launch detached so this console closes immediately
start "" "%~dp0target\release\fake-star-system.exe"
exit /b 0
