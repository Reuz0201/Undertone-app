@echo off
chcp 65001 >nul
cd /d "%~dp0"
title Undertone (Rust)

where cargo >nul 2>nul
if errorlevel 1 (
    echo.
    echo   Rust не найден. Поставь его с https://rustup.rs ^(там же предложат Visual Studio Build Tools, соглашайся^)
    echo   и запусти этот файл ещё раз.
    echo.
    echo   Просто посмотреть плеер можно без Rust: Undertone-win-x64\Undertone.exe
    echo.
    pause
    exit /b 1
)

echo.
echo   Собираю. Первый раз долго, минут 5-15, дальше около минуты.
echo.
cargo build --release -p undertone --features tauri/custom-protocol
if errorlevel 1 (
    echo.
    echo   Не собралось, ошибка выше.
    pause
    exit /b 1
)
start "" "target\release\Undertone.exe"
