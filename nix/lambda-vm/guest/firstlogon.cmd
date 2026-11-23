@echo off
rem The Lambda VM guest, first logon (plan section 07): trust the IVSHMEM driver's publisher,
rem install the drivers from the D: image, keep the machine awake, and start the agent at
rem every logon. %1 is the D: image's drive.
mode COM1 BAUD=115200 PARITY=N DATA=8 STOP=1 >nul
certutil -f -addstore TrustedPublisher %1\lambda\drivers\redhat.cer >nul
call %1\lambda\setup.cmd %1
net accounts /maxpwage:unlimited >nul
reg add HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Run /v LambdaAgent /t REG_SZ /d "cmd /c for %%d in (D E F G H I J K) do if exist %%d:\lambda\logon.cmd %%d:\lambda\logon.cmd %%d:" /f >nul
echo lambda: first logon done > COM1
