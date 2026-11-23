@echo off
rem Phase V0 guest, every logon: drivers and the guest tuning of plan section 06.
rem Each step is safe to repeat.
pnputil /add-driver C:\lambda-v0\drivers\ivshmem\ivshmem.inf /install >nul
if exist C:\lambda-v0\drivers\vioserial\vioser.inf pnputil /add-driver C:\lambda-v0\drivers\vioserial\vioser.inf /install >nul
for %%s in (DiagTrack DPS SysMain wuauserv WSearch Audiosrv) do (
  sc config %%s start= disabled >nul 2>&1
  sc stop %%s >nul 2>&1
)
rem High performance power plan; no sleep, no hibernation, no screen timeout.
powercfg /setactive 8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c >nul 2>&1
powercfg /hibernate off >nul 2>&1
powercfg /change standby-timeout-ac 0 >nul 2>&1
powercfg /change monitor-timeout-ac 0 >nul 2>&1
echo lambda-v0: setup done
