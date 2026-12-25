# Install dvn for the current user on Windows.
#
#   irm https://github.com/mgao6767/dvn/releases/latest/download/install.ps1 | iex
#
# DVN_INSTALL_DIR  where the program goes. The default is Programs\dvn in the local
#                  application data, which is also added to the PATH of the user
# DVN_VERSION      a release such as v0.1.0, the latest by default

# In a script block, so that nothing here changes the shell that runs it.
& {
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

    if (-not [Environment]::Is64BitOperatingSystem) {
        throw 'dvn was not installed: there is no package for 32-bit Windows.'
    }
    $releases = 'https://github.com/mgao6767/dvn/releases'
    $from = if ($env:DVN_VERSION) { "$releases/download/$env:DVN_VERSION" } else { "$releases/latest/download" }
    $file = 'dvn-x86_64-pc-windows-msvc.zip'
    $dir = if ($env:DVN_INSTALL_DIR) { $env:DVN_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA 'Programs\dvn' }

    $temp = Join-Path ([IO.Path]::GetTempPath()) ('dvn-' + [Guid]::NewGuid())
    New-Item -ItemType Directory -Path $temp | Out-Null
    try {
        $zip = Join-Path $temp $file
        Invoke-WebRequest -UseBasicParsing "$from/$file" -OutFile $zip
        Invoke-WebRequest -UseBasicParsing "$from/$file.sha256" -OutFile "$zip.sha256"
        $expected = (Get-Content "$zip.sha256" -Raw).Split(' ')[0]
        if ((Get-FileHash $zip -Algorithm SHA256).Hash -ne $expected) {
            throw 'dvn was not installed: the download does not match its checksum.'
        }
        Expand-Archive $zip -DestinationPath $temp
        $exe = Get-ChildItem $temp -Recurse -Filter dvn.exe | Select-Object -First 1
        New-Item -ItemType Directory -Path $dir -Force | Out-Null
        Copy-Item $exe.FullName (Join-Path $dir 'dvn.exe') -Force
    } finally {
        Remove-Item $temp -Recurse -Force
    }
    $version = & (Join-Path $dir 'dvn.exe') --version
    Write-Host "Installed $version in $dir"

    if (-not $env:DVN_INSTALL_DIR) {
        # Read without expanding, so that entries such as %USERPROFILE%\bin stay as they are.
        $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $true)
        try {
            $path = [string]$key.GetValue('Path', '', 'DoNotExpandEnvironmentNames')
            if (($path -split ';') -notcontains $dir) {
                $key.SetValue('Path', (@($path.TrimEnd(';'), $dir) -ne '' -join ';'), 'ExpandString')
                # Setting any variable tells the running programs that the environment changed.
                [Environment]::SetEnvironmentVariable('DVN_INSTALLER', $null, 'User')
                Write-Host 'It is in your PATH. Open a new terminal to use it elsewhere.'
            }
        } finally {
            $key.Close()
        }
        if (($env:Path -split ';') -notcontains $dir) { $env:Path += ";$dir" }
    }
}
