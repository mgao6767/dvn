# Install rdv for the current user on Windows.
#
#   irm https://github.com/mgao6767/rdv/releases/latest/download/install.ps1 | iex
#
# RDV_INSTALL_DIR  where the program goes. The default is Programs\rdv in the local
#                  application data, which is also added to the PATH of the user
# RDV_VERSION      a release such as v0.1.0, the latest by default

# In a script block, so that nothing here changes the shell that runs it.
& {
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

    if (-not [Environment]::Is64BitOperatingSystem) {
        throw 'rdv was not installed: there is no package for 32-bit Windows.'
    }
    $releases = 'https://github.com/mgao6767/rdv/releases'
    $from = if ($env:RDV_VERSION) { "$releases/download/$env:RDV_VERSION" } else { "$releases/latest/download" }
    $file = 'rdv-x86_64-pc-windows-msvc.zip'
    $dir = if ($env:RDV_INSTALL_DIR) { $env:RDV_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA 'Programs\rdv' }

    $temp = Join-Path ([IO.Path]::GetTempPath()) ('rdv-' + [Guid]::NewGuid())
    New-Item -ItemType Directory -Path $temp | Out-Null
    try {
        $zip = Join-Path $temp $file
        Invoke-WebRequest -UseBasicParsing "$from/$file" -OutFile $zip
        Invoke-WebRequest -UseBasicParsing "$from/$file.sha256" -OutFile "$zip.sha256"
        $expected = (Get-Content "$zip.sha256" -Raw).Split(' ')[0]
        if ((Get-FileHash $zip -Algorithm SHA256).Hash -ne $expected) {
            throw 'rdv was not installed: the download does not match its checksum.'
        }
        Expand-Archive $zip -DestinationPath $temp
        $exe = Get-ChildItem $temp -Recurse -Filter rdv.exe | Select-Object -First 1
        New-Item -ItemType Directory -Path $dir -Force | Out-Null
        Copy-Item $exe.FullName (Join-Path $dir 'rdv.exe') -Force
    } finally {
        Remove-Item $temp -Recurse -Force
    }
    $version = & (Join-Path $dir 'rdv.exe') --version
    Write-Host "Installed $version in $dir"

    if (-not $env:RDV_INSTALL_DIR) {
        # Read without expanding, so that entries such as %USERPROFILE%\bin stay as they are.
        $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $true)
        try {
            $path = [string]$key.GetValue('Path', '', 'DoNotExpandEnvironmentNames')
            if (($path -split ';') -notcontains $dir) {
                $key.SetValue('Path', (@($path.TrimEnd(';'), $dir) -ne '' -join ';'), 'ExpandString')
                # Setting any variable tells the running programs that the environment changed.
                [Environment]::SetEnvironmentVariable('RDV_INSTALLER', $null, 'User')
                Write-Host 'It is in your PATH. Open a new terminal to use it elsewhere.'
            }
        } finally {
            $key.Close()
        }
        if (($env:Path -split ';') -notcontains $dir) { $env:Path += ";$dir" }
    }
}
