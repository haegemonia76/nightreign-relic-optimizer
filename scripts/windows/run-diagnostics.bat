@echo off
rem Runs nr-diagnostics.ps1 (read-only). The execution-policy bypass applies to this one run only;
rem it does not change any setting of the machine.
cd /d "%~dp0"
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0nr-diagnostics.ps1"
echo.
pause
