@echo off
chcp 65001 >nul
cd /d "%~dp0.."
python tools\restore_display.py
echo.
pause
