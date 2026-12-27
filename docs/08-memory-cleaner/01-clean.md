# 手动清理内存

## Ubuntu 内存清理

从主界面选择「内存清理」，或在[项目目录](../01-development/01-build.md#ubuntu-研发主机)运行 `bash linux/dev.sh run memory_cleaner`。窗口每两秒读取 `/proc/meminfo` 中的物理内存总量和可用量，以及 `/proc/self/status` 中的进程驻留量。

点击「释放本进程空闲内存」后，程序调用 glibc 的 `malloc_trim`，尝试将分配器可释放的页面交还系统。界面显示前后驻留量。仍在使用的内存和剪贴板记录会保留。该操作无需提权，只影响 PanTools 本身，驻留量可能不变。

以下操作适用于 Windows。

## 打开与配置

按 `Alt+Space`，输入「内存清理」、`ncql` 或 `Mem Reduct`，按回车打开浮窗。这里每秒刷新物理内存的已用比例、容量和可用量。按 `Esc`、点外部或切换应用可关闭窗口。

点「立即清理」或再次按回车，任务启动后浮窗自动关闭，PanTools 继续驻留托盘。重新打开浮窗可以查看后台清理是否仍在运行，或查看上次清理结果。清理期间不能重复启动。若任务未能启动，浮窗会保留并提示原因。

在浮窗点「设置」，或在主设置窗双击「内存清理」，可修改清理项目和专属触发键。默认加入快捷启动，不占用独立热键。启用时至少选择一项。设置保存在[唯一配置文件](../02-app/01-design.md#3-唯一配置文件格式)的 `tools.memory_cleaner` 中。只手动清理，无常驻轮询、定时清理或额外程序。

## 权限和清理项目

PanTools [启动时必须取得管理员权限](../02-app/01-design.md#登录启动与权限)。托盘驻留期间可反复清理，无需重启或再次确认授权。启动程序或打开浮窗都不会自动清理。

| 项目 | 默认 | 作用 |
| --- | --- | --- |
| 进程工作集 | 开 | 请求系统统一缩减进程工作集 |
| 系统文件缓存 | 开 | 缩减文件系统缓存的工作集，保留缓存限额策略 |
| 已修改页面列表 | 关 | 将已修改的内存页写回磁盘，可能导致明显卡顿 |
| 全部备用列表 | 关 | 清空所有优先级的备用页，重新访问时可能需要读盘 |
| 低优先级备用列表 | 开 | 仅清空优先级为 0 的备用页 |
| 已修改文件缓存 | 开 | 将本机固定卷的待写数据刷入磁盘，显示成功卷数和总卷数 |
| 注册表缓存 | 开 | 将注册表缓存写回磁盘 |
| 合并相同内存页 | 开 | 请求系统合并内容相同的物理页，显示合并页数 |

清理可能让应用在下次访问数据时变慢，建议按需使用。以上操作不结束进程、不删除文件，也不清空剪贴板历史。

## 结果与验证

浮窗逐项显示完成情况。分母只统计当前权限下尝试执行的项目。某一项失败不会中止后续操作。部分卷写回失败时，该项不计为完整成功，行内保留成功卷数与第一个错误。部分系统信息类受 Windows 版本和本机策略限制。

占用下降量取自清理前后全机已用物理内存的差值，其他应用也会影响读数。写回缓存、合并页面或清空备用页后，可用内存可能没有增加。上次结果仅保留在本次进程内，保存内存清理设置后清除。

## 实现依据

用 REA 静态检查 Mem Reduct 3.5.2 x64，手动清理入口为 `0x1400235E0`，`ReductMask2` 默认值为 `0xE7`。该版本在 `0x140023220` 枚举卷并写回文件缓存，在 `0x14001A400` 读取清理前后内存用量。以上地址对应映像基址 `0x140000000`。

[系统清理](../../windows/src/memory_cleaner/native.rs)按上述顺序执行。工作集和页面列表对应 `NtSetSystemInformation` 信息类 80 的命令 2、3、4、5，注册表和页面合并分别使用信息类 155、130。文件缓存改用 [SetSystemFileCacheSize](https://learn.microsoft.com/en-us/windows/win32/api/memoryapi/nf-memoryapi-setsystemfilecachesize)，卷写回使用 [FlushFileBuffers](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-flushfilebuffers)，范围限定为本机固定卷。运行时无需安装 Mem Reduct。

打开浮窗时会再次检查权限。如果权限检查失败，工具会跳过系统级操作，仅允许[在当前登录会话内](../../windows/src/memory_cleaner/session.rs)对可访问的进程调用 [EmptyWorkingSet](https://learn.microsoft.com/en-us/windows/win32/api/psapi/nf-psapi-emptyworkingset)。

在项目根目录运行 `cargo test --manifest-path windows/Cargo.toml memory_cleaner`。测试用模拟操作检查系统级执行顺序和失败处理，真实工作集整理仅针对测试进程自身。
