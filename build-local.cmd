@echo off
rem Сборка без CI: build-local.cmd [-Package] [-Fences]
where pwsh >nul 2>nul
if %ERRORLEVEL%==0 (
    pwsh -NoProfile -ExecutionPolicy Bypass -File "%~dp0build-local.ps1" %*
) else (
    powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0build-local.ps1" %*
)
exit /b %ERRORLEVEL%
