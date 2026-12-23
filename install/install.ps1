# Installs triple-m for your user only (no admin). Run it from the folder you unpacked.
# It copies triple-m.exe to %LOCALAPPDATA%\triple-m\bin and adds that folder to YOUR PATH.
# It also puts a Triple M icon on your desktop and in the Start menu, which opens it in your browser.
# Read it first: it is short.
param([switch]$NoPath, [switch]$NoIcon)
$ErrorActionPreference = 'Stop'

$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$exe = Join-Path $here 'triple-m.exe'
if (-not (Test-Path $exe)) {
    Write-Error "triple-m.exe was not found next to this script ($here). Unpack the whole download first."
    exit 1
}

$dest = Join-Path $env:LOCALAPPDATA 'triple-m\bin'
New-Item -ItemType Directory -Force -Path $dest | Out-Null
$target = Join-Path $dest 'triple-m.exe'
# Copies that were still open during an earlier install. One that is open even now stays.
Get-ChildItem $dest -Filter 'triple-m.exe.old-*' | Remove-Item -Force -ErrorAction SilentlyContinue
$aside = $null
try {
    Copy-Item -Force $exe $target
} catch [System.IO.IOException] {
    # Windows does not replace a program that is open, but it can be renamed. The open one goes on.
    $aside = "$target.old-" + [Guid]::NewGuid()
    Move-Item $target $aside
    try { Copy-Item $exe $target } catch { Move-Item -Force $aside $target; throw }
}
Write-Host "Installed: $target"
if ($aside) {
    Write-Host 'Triple M is still open somewhere. That window goes on with the old version: close it and open it again.'
}

if (-not $NoPath) {
    $current = [Environment]::GetEnvironmentVariable('Path', 'User')
    if ($null -eq $current) { $current = '' }
    $parts = $current -split ';' | Where-Object { $_ -ne '' }
    if ($parts -notcontains $dest) {
        $new = (($parts + $dest) -join ';')
        [Environment]::SetEnvironmentVariable('Path', $new, 'User')
        Write-Host "Added $dest to your PATH."
    }
}

if (-not $NoIcon) {
    # Without the icon the program still works, so a problem here does not stop the install.
    try {
        Copy-Item -Force (Join-Path $here 'triple-m.ico') (Join-Path $dest 'triple-m.ico')
        $shell = New-Object -ComObject WScript.Shell
        foreach ($place in 'Desktop', 'Programs') {
            $folder = [Environment]::GetFolderPath($place)
            if (-not $folder) { continue }
            $link = $shell.CreateShortcut((Join-Path $folder 'Triple M.lnk'))
            $link.TargetPath = Join-Path $dest 'triple-m.exe'
            $link.Arguments = 'window'
            $link.WorkingDirectory = $env:USERPROFILE
            $link.IconLocation = (Join-Path $dest 'triple-m.ico') + ',0'
            $link.Description = 'Open Triple M in your browser'
            $link.WindowStyle = 7  # start the text window minimised; closing it stops Triple M
            $link.Save()
        }
        Write-Host 'Added the Triple M icon to your desktop and Start menu.'
        Write-Host ''
        Write-Host 'Double-click it to start. It opens in your browser and asks for your free Groq key once.'
    } catch {
        Write-Warning "The icon could not be added: $_ The program itself is installed."
    }
}
Write-Host ''
Write-Host 'Prefer the terminal? Open a NEW Command Prompt window, then run:'
Write-Host '  triple-m setup    (asks for your free Groq key once)'
Write-Host '  triple-m doctor   (checks everything)'
