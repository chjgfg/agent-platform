param(
    [string]$Binary = '',
    [switch]$Migrate,
    [switch]$Check,
    [switch]$CopyAdminToken
)

$ErrorActionPreference = 'Stop'
# 本文件不保存凭证；当前 Windows 用户从凭据管理器读取本机配置。
if (-not ('AgentPlatform.LocalCredential' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Text;
namespace AgentPlatform {
    public static class LocalCredential {
        [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
        private struct Credential {
            public uint Flags, Type;
            public string TargetName, Comment;
            public System.Runtime.InteropServices.ComTypes.FILETIME LastWritten;
            public uint CredentialBlobSize;
            public IntPtr CredentialBlob;
            public uint Persist, AttributeCount;
            public IntPtr Attributes;
            public string TargetAlias, UserName;
        }
        [DllImport("advapi32.dll", EntryPoint = "CredReadW", CharSet = CharSet.Unicode, SetLastError = true)]
        private static extern bool CredRead(string target, uint type, uint flags, out IntPtr value);
        [DllImport("advapi32.dll")]
        private static extern void CredFree(IntPtr value);
        public static string Read() {
            IntPtr pointer;
            if (!CredRead("agent-platform/local/backend", 1, 0, out pointer))
                throw new System.ComponentModel.Win32Exception(Marshal.GetLastWin32Error(), "无法读取本机后端凭据");
            try {
                var value = (Credential)Marshal.PtrToStructure(pointer, typeof(Credential));
                var bytes = new byte[value.CredentialBlobSize];
                Marshal.Copy(value.CredentialBlob, bytes, 0, bytes.Length);
                return Encoding.UTF8.GetString(bytes);
            } finally { CredFree(pointer); }
        }
    }
}
'@
}

$settings = [AgentPlatform.LocalCredential]::Read() | ConvertFrom-Json
if ($Check) {
    # 只显示配置是否齐全，不输出密码、令牌或主密钥。
    [pscustomobject]@{
        DatabaseConfigured = [bool]$settings.DATABASE_URL
        AdminConfigured = [bool]$settings.PLATFORM_ADMIN_TOKEN
        ModelEncryptionConfigured = [bool]$settings.MODEL_MASTER_KEY_BASE64
        DnsResolver = $settings.PLATFORM_DNS_RESOLVER
    } | Format-List
    return
}
if ($CopyAdminToken) {
    Set-Clipboard -Value $settings.PLATFORM_ADMIN_TOKEN
    Write-Host '管理令牌已复制到本机剪贴板，可在网页管理员登录处粘贴。'
    return
}

# 环境注入只作用于当前进程及其子进程，不写 .env 或用户级环境变量。
foreach ($property in $settings.PSObject.Properties) {
    [Environment]::SetEnvironmentVariable($property.Name, [string]$property.Value, 'Process')
}
$repository = Split-Path -Parent $PSScriptRoot
Push-Location -LiteralPath $repository
try {
    if ($Binary) {
        if (-not (Test-Path -LiteralPath $Binary -PathType Leaf)) { throw '指定的后端程序不存在。' }
        if ($Migrate) { & $Binary --migrate } else { & $Binary }
    } elseif ($Migrate) {
        & cargo run -p platform-backend -- --migrate
    } else {
        & cargo run -p platform-backend
    }
    if ($LASTEXITCODE -ne 0) { throw "后端退出，代码 $LASTEXITCODE。" }
} finally {
    Pop-Location
}
