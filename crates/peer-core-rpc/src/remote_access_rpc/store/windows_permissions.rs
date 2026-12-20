use std::{
    io,
    path::Path,
    process::{Command, Stdio},
};

fn powershell_for_acl(path: &Path) -> io::Result<Command> {
    let powershell = peer_store::windows_system_directory()
        .ok_or_else(|| io::Error::other("Windows system directory unavailable"))?
        .join("WindowsPowerShell/v1.0");
    let mut command = Command::new(powershell.join("powershell.exe"));
    command
        .args(["-NoProfile", "-NonInteractive", "-Command"])
        // A PowerShell 7 parent can supply modules incompatible with Windows PowerShell.
        .env("PSModulePath", powershell.join("Modules"))
        .env("PEER_REMOTE_ACCESS_ACL_PATH", path)
        .stdin(Stdio::null());
    Ok(command)
}

// On Windows, a same-directory temporary file inherits the data directory's
// DACL. Reject shared directories and existing files with a broader DACL
// before opening or publishing remote credentials there.
pub(super) fn ensure_private(path: &Path) -> io::Result<()> {
    let status = powershell_for_acl(path)?
        .arg(
            r#"
$ErrorActionPreference = 'Stop'
$current = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
$acl = Get-Acl -LiteralPath $env:PEER_REMOTE_ACCESS_ACL_PATH
$privileged = @($current, 'S-1-5-18', 'S-1-5-32-544')
$owner = $acl.GetOwner([Security.Principal.SecurityIdentifier]).Value
if ($owner -notin $privileged) { exit 1 }
$rules = $acl.GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier])
if ($rules.Count -eq 0) { exit 1 }
foreach ($rule in $rules) {
    if ($rule.AccessControlType -eq 'Allow' -and $rule.IdentityReference.Value -notin $privileged) {
        exit 1
    }
}
"#,
        )
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "remote access requires a private Windows data directory",
        ))
    }
}

#[cfg(test)]
pub(super) fn make_test_directory_private(path: &Path) -> io::Result<()> {
    let output = powershell_for_acl(path)?
        .arg(
            r#"
$ErrorActionPreference = 'Stop'
$path = $env:PEER_REMOTE_ACCESS_ACL_PATH
$current = [Security.Principal.WindowsIdentity]::GetCurrent().User
$acl = Get-Acl -LiteralPath $path
$acl.SetAccessRuleProtection($true, $false)
$rule = [Security.AccessControl.FileSystemAccessRule]::new(
    $current, 'FullControl', 'ContainerInherit, ObjectInherit', 'None', 'Allow'
)
$acl.SetAccessRule($rule)
Set-Acl -LiteralPath $path -AclObject $acl
"#,
        )
        .output()?;
    if output.status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "could not set the private fixture ACL: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )))
    }
}
