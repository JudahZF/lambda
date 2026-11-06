@echo off
rem Phase V0 guest, first logon: copy the payload, trust the IVSHMEM driver's publisher,
rem install the driver, keep the machine awake, and run the probe at every logon.
mode COM1 BAUD=115200 PARITY=N DATA=8 STOP=1 >nul
echo lambda-v0: first logon from %1 > COM1
mkdir C:\lambda-v0 2>nul
xcopy /y /e /q %1\lambda-v0 C:\lambda-v0\ >nul
certutil -f -addstore TrustedPublisher C:\lambda-v0\drivers\redhat.cer > COM1 2>&1
pnputil /add-driver C:\lambda-v0\drivers\ivshmem\ivshmem.inf /install > COM1 2>&1
net accounts /maxpwage:unlimited >nul
powercfg /hibernate off
powercfg /change standby-timeout-ac 0
powercfg /change monitor-timeout-ac 0
reg add HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Run /v LambdaV0 /t REG_SZ /d "C:\lambda-v0\logon.cmd" /f >nul
echo lambda-v0: first logon done > COM1
call C:\lambda-v0\logon.cmd
