# Installs graphene on Windows: downloads the release, checks it against its SHA-256 sum and puts the one file it
# consists of into a folder that is added to your PATH.
#
#   irm https://raw.githubusercontent.com/jackson-kanchanapally/graphene/main/install.ps1 | iex
#
# $env:GRAPHENE_VERSION      a version, such as v0.2.0 (default: the newest release)
# $env:GRAPHENE_INSTALL_DIR  where to put it (default: %LOCALAPPDATA%\Programs\graphene)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

function Install-Graphene {
    $repo = 'https://github.com/jackson-kanchanapally/graphene'
    $dir = if ($env:GRAPHENE_INSTALL_DIR) { $env:GRAPHENE_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA 'Programs\graphene' }

    $version = $env:GRAPHENE_VERSION
    if (-not $version) {
        # (The address that /releases/latest leads to ends in the version.)
        $request = [System.Net.HttpWebRequest]::Create("$repo/releases/latest")
        $request.UserAgent = 'graphene-install'
        $response = $request.GetResponse()
        $version = $response.ResponseUri.Segments[-1]
        $response.Close()
        if ($version -notlike 'v*') { throw "graphene: there is no release yet. With Rust installed: cargo install --git $repo" }
    }

    # (Windows on ARM runs this build too.)
    $name = "graphene-$version-x86_64-pc-windows-msvc"
    $tmp = Join-Path ([System.IO.Path]::GetTempPath()) ([System.Guid]::NewGuid())
    New-Item -ItemType Directory $tmp | Out-Null
    try {
        Write-Host "Downloading graphene $version"
        Invoke-WebRequest -UseBasicParsing "$repo/releases/download/$version/$name.zip" -OutFile "$tmp\$name.zip"
        Invoke-WebRequest -UseBasicParsing "$repo/releases/download/$version/$name.zip.sha256" -OutFile "$tmp\sum"
        $want = ((Get-Content "$tmp\sum" -Raw).Trim() -split '\s+')[0]
        $got = (Get-FileHash "$tmp\$name.zip" -Algorithm SHA256).Hash
        if (-not $want -or $want -ne $got) { throw 'graphene: the download does not match its checksum, so it was not installed' }
        Expand-Archive "$tmp\$name.zip" $tmp
        New-Item -ItemType Directory -Force $dir | Out-Null
        Copy-Item -Force "$tmp\$name\graphene.exe" "$dir\graphene.exe"
    }
    finally {
        Remove-Item -Recurse -Force $tmp
    }

    $path = [Environment]::GetEnvironmentVariable('Path', 'User')
    if (($path -split ';') -notcontains $dir) {
        [Environment]::SetEnvironmentVariable('Path', "$path;$dir".TrimStart(';'), 'User')
        $env:Path = "$env:Path;$dir"
    }
    Write-Host "Installed $(& "$dir\graphene.exe" --version) in $dir"
    Write-Host ''
    Write-Host "Next, in your app's folder:"
    Write-Host '  graphene init      # finds your app and writes .graphene/graphene.yaml'
    Write-Host '  graphene doctor    # says what is missing, if anything'
    Write-Host '  graphene smoke     # opens your app and checks it'
}

Install-Graphene
