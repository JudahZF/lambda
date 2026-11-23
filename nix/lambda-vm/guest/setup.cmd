@echo off
rem The Lambda VM guest: drivers and the tuning of plan section 06. Safe to repeat.
rem %1 is the D: image's drive.
pnputil /add-driver %1\lambda\drivers\ivshmem\ivshmem.inf /install >nul
pnputil /add-driver %1\lambda\drivers\vioserial\vioser.inf /install >nul
for %%s in (DiagTrack DPS SysMain wuauserv WSearch Audiosrv) do (
  sc config %%s start= disabled >nul 2>&1
  sc stop %%s >nul 2>&1
)
powercfg /setactive 8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c >nul 2>&1
powercfg /hibernate off >nul 2>&1
powercfg /change standby-timeout-ac 0 >nul 2>&1
powercfg /change monitor-timeout-ac 0 >nul 2>&1
