# Installs nytem for the terminal with one line, in PowerShell on Windows:
#   irm https://raw.githubusercontent.com/dangodaniel80-web/triple-m/main/install/get.ps1 | iex
# It downloads the latest release, checks that it arrived whole, and runs the installer inside it.
# No admin, no icon. Read it first: it is short.

# In a block of its own, so it leaves no settings behind in your PowerShell window.
& {
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'
    $program = 'nytem'
    $file = 'nytem-windows-x64.zip'
    $from = 'https://github.com/dangodaniel80-web/triple-m/releases/latest/download'
    $temp = Join-Path ([IO.Path]::GetTempPath()) ('nytem-' + [Guid]::NewGuid())
    New-Item -ItemType Directory -Path $temp | Out-Null
    try {
        $zip = Join-Path $temp $file
        Write-Host "Downloading $file"
        try {
            try {
                Invoke-WebRequest -UseBasicParsing "$from/$file" -OutFile $zip
            } catch {
                # Nytem was called Triple M up to version 0.3.6, and so were its files.
                $program = 'triple-m'
                $file = 'triple-m-windows-x64.zip'
                Write-Host "Trying $file"
                $zip = Join-Path $temp $file
                Invoke-WebRequest -UseBasicParsing "$from/$file" -OutFile $zip
            }
        } catch {
            throw "The download did not work, so nothing was installed. Check your internet connection. If a new version just came out, its files are still being made: try again in an hour. ($_)"
        }
        Invoke-WebRequest -UseBasicParsing "$from/$file.sha256" -OutFile "$zip.sha256"
        $wanted = ((Get-Content "$zip.sha256" -Raw).Trim() -split '\s+')[0].TrimStart('\')
        if ((Get-FileHash $zip -Algorithm SHA256).Hash -ne $wanted) {
            throw 'The download is damaged, so nothing was installed. Try again.'
        }
        Expand-Archive $zip -DestinationPath $temp
        $script = Join-Path $temp "$program\install.ps1"
        $extra = @()
        # The first release had no icon, and no switch for it.
        if ((Get-Content $script -Raw) -match 'NoIcon') { $extra = @('-NoIcon') }
        powershell -NoProfile -ExecutionPolicy Bypass -File $script @extra
        if ($LASTEXITCODE -ne 0) { throw 'The installer did not finish.' }
    } finally {
        Remove-Item -Recurse -Force $temp
    }
}
