# Installs nytem for your user only (no admin). Run it from the folder you unpacked.
# It copies nytem.exe to %LOCALAPPDATA%\nytem\bin and adds that folder to YOUR PATH.
# It also puts a Nytem icon on your desktop and in the Start menu, which opens it in your browser.
# Read it first: it is short.
param([switch]$NoPath, [switch]$NoIcon)
$ErrorActionPreference = 'Stop'

$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$exe = Join-Path $here 'nytem.exe'
if (-not (Test-Path $exe)) {
    Write-Error "nytem.exe was not found next to this script ($here). Unpack the whole download first."
    exit 1
}

# Copies the program to a place where an older copy may be open.
function Copy-Program($target) {
    $folder = Split-Path -Parent $target
    # Copies that were still open during an earlier install. One that is open even now stays.
    Get-ChildItem $folder -Filter "$(Split-Path -Leaf $target).old-*" | Remove-Item -Force -ErrorAction SilentlyContinue
    try {
        Copy-Item -Force $exe $target
    } catch [System.IO.IOException] {
        # Windows does not replace a program that is open, but it can be renamed. The open one goes on.
        $aside = "$target.old-" + [Guid]::NewGuid()
        Move-Item $target $aside
        try { Copy-Item $exe $target } catch { Move-Item -Force $aside $target; throw }
        Write-Host 'Nytem is still open somewhere. That window goes on with the old version: close it and open it again.'
    }
    Write-Host "Installed: $target"
}

$dest = Join-Path $env:LOCALAPPDATA 'nytem\bin'
New-Item -ItemType Directory -Force -Path $dest | Out-Null
Copy-Program (Join-Path $dest 'nytem.exe')
# Nytem was called Triple M before. Whoever has that one can go on typing triple-m.
$old = Join-Path $env:LOCALAPPDATA 'triple-m\bin\triple-m.exe'
if (Test-Path $old) {
    Copy-Program $old
    Write-Host 'Triple M is now Nytem. The command triple-m still works, and opens Nytem.'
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
        Copy-Item -Force (Join-Path $here 'nytem.ico') (Join-Path $dest 'nytem.ico')
        $shell = New-Object -ComObject WScript.Shell
        foreach ($place in 'Desktop', 'Programs') {
            $folder = [Environment]::GetFolderPath($place)
            if (-not $folder) { continue }
            # The icon from before the new name.
            Remove-Item -Force (Join-Path $folder 'Triple M.lnk') -ErrorAction SilentlyContinue
            $link = $shell.CreateShortcut((Join-Path $folder 'Nytem.lnk'))
            $link.TargetPath = Join-Path $dest 'nytem.exe'
            $link.Arguments = 'window'
            $link.WorkingDirectory = $env:USERPROFILE
            $link.IconLocation = (Join-Path $dest 'nytem.ico') + ',0'
            $link.Description = 'Open Nytem in your browser'
            $link.WindowStyle = 7  # start the text window minimised; closing it stops Nytem
            $link.Save()
        }
        Write-Host 'Added the Nytem icon to your desktop and Start menu.'
        Write-Host ''
        Write-Host 'Double-click it to start. It opens in your browser and asks for your free Groq key once.'
    } catch {
        Write-Warning "The icon could not be added: $_ The program itself is installed."
    }
}
Write-Host ''
Write-Host 'Prefer the terminal? Open a NEW Command Prompt window, then run:'
Write-Host '  nytem setup    (asks for your free Groq key once)'
Write-Host '  nytem doctor   (checks everything)'
