@echo off
rem Phase V0 guest, every logon: take a newer payload from a removable drive, then run it.
del C:\lambda-v0\agent.mode 2>nul
for %%d in (D E F G H I J K) do if exist %%d:\lambda-v0\run.cmd xcopy /y /e /q %%d:\lambda-v0 C:\lambda-v0\ >nul
mode COM1 BAUD=115200 PARITY=N DATA=8 STOP=1 >nul
call C:\lambda-v0\run.cmd > COM1 2>&1
