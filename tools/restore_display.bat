@echo off
chcp 65001 >nul
cd /d "%~dp0.."
if exist "%~dp0..\python\python.exe" (
  "%~dp0..\python\python.exe" tools\restore_display.py
) else (
  python tools\restore_display.py
)
echo.
pause
