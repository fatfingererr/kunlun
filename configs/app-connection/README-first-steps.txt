kunlun connection pack / kunlun 连接包
=======================================

English
-------

This pack holds the two files that connect the kunlun apps to your operator's gateway. The apps you
downloaded from GitHub carry no connection settings; without these two files they cannot log in.

  connection.env   gateway address and ports of the operator
  certs/ca.pem     the operator's CA certificate (the apps only trust a gateway that this CA signed)

Your account and password are NOT in this pack. The operator sends them separately.

Step 1. Check the CA file before you use it
  Compute the SHA-256 of certs/ca.pem and read the first 8 and the last 8 characters to the operator by
  phone (or in person). Do not use the file if they differ from what the operator says. The value in
  CONNECTION-SHA256.txt is only a convenience: this pack travelled over the same channel as the file,
  so only the phone check protects you.
    Windows (PowerShell):  Get-FileHash -Algorithm SHA256 .\certs\ca.pem
    macOS:                 shasum -a 256 certs/ca.pem
    Linux:                 sha256sum certs/ca.pem

Step 2. Put the two files next to the app
  Unpack the app you downloaded into a folder you can write to, then copy:
    connection.env  ->  the app folder, next to the executable
    certs/ca.pem    ->  the certs folder of the app folder (certs/ca.pem)

  Trading app (kunlun-trading-app), all systems: the unpacked folder, next to kunlun-trading-app
    (kunlun-trading-app.exe on Windows).
  Manager app (kunlun-manager-app), portable zip or tar.gz, all systems: the unpacked folder, next to
    kunlun-manager-app (kunlun-manager-app.exe on Windows).
  Manager app installed with the Windows installer: the install folder, %LOCALAPPDATA%\kunlun-manager-app\
    (connection.env next to kunlun-manager-app.exe, ca.pem in its certs\ folder).
  macOS: the apps are not signed. After unpacking, run
    xattr -dr com.apple.quarantine <the unpacked folder>
  once, then start the app.

Step 3. Start the app and log in with the account and password from the operator.

New versions: the Windows and macOS trading app offers updates itself; an update replaces connection.env
with the operator's current one and never touches certs/ca.pem. For every other case, download the new
package from GitHub and copy connection.env and certs/ca.pem into it again.

If the operator sends a new pack (new address or new CA), repeat steps 1 and 2.

Simplified Chinese / 简体中文
----------------------------

本连接包含有两个文件，让 kunlun 应用程序连到运营者的网关。你从 GitHub 下载的应用程序不含连接设置，
没有这两个文件就无法登录。

  connection.env   运营者的网关地址与端口
  certs/ca.pem     运营者的 CA 证书（应用程序只信任由这张 CA 签发的网关）

账号和密码不在本连接包内，运营者会另外提供。

步骤一：使用前先核对 CA 文件
  计算 certs/ca.pem 的 SHA-256，用电话（或当面）向运营者念出前 8 位和后 8 位，与运营者说的不一致就不要使用。
  CONNECTION-SHA256.txt 里的值只是方便对照：本连接包与该文件走的是同一个渠道，真正能防止被调包的是电话核对。
    Windows (PowerShell)：Get-FileHash -Algorithm SHA256 .\certs\ca.pem
    macOS：               shasum -a 256 certs/ca.pem
    Linux：               sha256sum certs/ca.pem

步骤二：把两个文件放到应用程序旁边
  先把下载的应用程序解压到一个可以写入的文件夹，再复制：
    connection.env  ->  应用程序文件夹，与执行文件放在一起
    certs/ca.pem    ->  应用程序文件夹里的 certs 文件夹（certs/ca.pem）

  交易终端（kunlun-trading-app），所有系统：解压后的文件夹，与 kunlun-trading-app
    （Windows 为 kunlun-trading-app.exe）放在一起。
  管理端（kunlun-manager-app），可携式 zip 或 tar.gz，所有系统：解压后的文件夹，与 kunlun-manager-app
    （Windows 为 kunlun-manager-app.exe）放在一起。
  用 Windows 安装程序安装的管理端：安装文件夹 %LOCALAPPDATA%\kunlun-manager-app\
    （connection.env 放在 kunlun-manager-app.exe 旁边，ca.pem 放在其中的 certs\ 文件夹）。
  macOS：应用程序没有签名。解压后先执行一次
    xattr -dr com.apple.quarantine <解压后的文件夹>
  再启动应用程序。

步骤三：启动应用程序，用运营者提供的账号和密码登录。

新版本：Windows 和 macOS 的交易终端会自己提示更新；更新会把 connection.env 换成运营者当前的版本，
但不会动 certs/ca.pem。其他情况请从 GitHub 下载新版，再把 connection.env 和 certs/ca.pem 复制进去。

运营者发来新的连接包（新地址或新 CA）时，请重新做步骤一和步骤二。
