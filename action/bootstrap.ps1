# Install the verified release executable before passing control to the Rust frontend.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

function Copy-Limited([IO.Stream] $Source, [IO.Stream] $Target, [long] $Limit) {
    $buffer = [byte[]]::new(64KB)
    $copied = 0L
    while (($length = $Source.Read($buffer, 0, $buffer.Length)) -gt 0) {
        $copied += $length
        if ($copied -gt $Limit) { throw 'The release data exceeds the allowed size.' }
        $Target.Write($buffer, 0, $length)
    }
}

function Save-Limited([string] $Url, [string] $File, [long] $Limit) {
    $client = [Net.Http.HttpClient]::new()
    $client.Timeout = [TimeSpan]::FromSeconds(120)
    $client.MaxResponseContentBufferSize = $Limit
    try {
        $response = $client.GetAsync($Url).GetAwaiter().GetResult()
        try {
            $null = $response.EnsureSuccessStatusCode()
            $source = $response.Content.ReadAsStream()
            $target = [IO.File]::Create($File)
            try { Copy-Limited $source $target $Limit } finally { $target.Dispose() }
        } finally { $response.Dispose() }
    } finally {
        $client.Dispose()
    }
}

if ($env:GITHUB_EVENT_NAME -eq 'pull_request_target') {
    throw 'Use a pull_request workflow for tinker.'
}
if ($env:TINKER_VERSION -cnotmatch '^v[0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.-]+)?\z') {
    throw 'Set version to a tinker release tag.'
}
foreach ($path in @('.tinker', '.tinker/cache')) {
    $item = Get-Item -LiteralPath (Join-Path $env:GITHUB_WORKSPACE $path) -Force -ErrorAction SilentlyContinue
    if ($null -ne $item -and (!$item.PSIsContainer -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint))) {
        throw 'The tinker cache must be a directory inside the checked-out workspace.'
    }
}
$triple = switch ("$env:RUNNER_OS/$env:RUNNER_ARCH") {
    'Linux/X64' { 'x86_64-unknown-linux-musl' }
    'Linux/ARM64' { 'aarch64-unknown-linux-musl' }
    'macOS/X64' { 'x86_64-apple-darwin' }
    'macOS/ARM64' { 'aarch64-apple-darwin' }
    'Windows/X64' { 'x86_64-pc-windows-msvc' }
    default { throw 'No tinker release matches this runner.' }
}
$id = [Guid]::NewGuid().ToString('N')
$directory = Join-Path $env:RUNNER_TEMP "tinker-$id"
if ($directory -match '[\r\n]') { throw 'The runner temporary path contains a line break.' }
$null = New-Item -ItemType Directory -Path $directory
$windows = $env:RUNNER_OS -eq 'Windows'
$extension = if ($windows) { 'zip' } else { 'tar.gz' }
$archiveName = "tinker-$triple.$extension"
$archive = Join-Path $directory $archiveName
$checksum = "$archive.sha256"
$binary = Join-Path $directory $(if ($windows) { 'tinker.exe' } else { 'tinker' })
$base = "https://github.com/PlugFox/tinker/releases/download/$env:TINKER_VERSION"
Save-Limited "$base/$archiveName.sha256" $checksum 256
$pattern = '\A([0-9a-f]{64}) \*' + [regex]::Escape($archiveName) + '\r?\n(?:\r?\n)?\z'
if ([IO.File]::ReadAllText($checksum) -cnotmatch $pattern) { throw 'Invalid release checksum file.' }
$expected = $Matches[1]
Save-Limited "$base/$archiveName" $archive 64MB
if ((Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash -ne $expected) {
    throw 'The tinker release checksum does not match.'
}

$destination = [IO.File]::Create($binary)
try {
    if ($windows) {
        $zip = [IO.Compression.ZipFile]::OpenRead($archive)
        try {
            $entries = @($zip.Entries | Where-Object { $_.FullName -ceq 'tinker.exe' })
            if ($entries.Count -ne 1) { throw 'The release must contain one executable.' }
            $source = $entries[0].Open()
            try { Copy-Limited $source $destination 64MB } finally { $source.Dispose() }
        } finally { $zip.Dispose() }
    } else {
        $compressed = [IO.File]::OpenRead($archive)
        $tar = [IO.File]::Create((Join-Path $directory 'release.tar'))
        $gzip = [IO.Compression.GZipStream]::new($compressed, [IO.Compression.CompressionMode]::Decompress)
        try { Copy-Limited $gzip $tar 128MB } finally { $gzip.Dispose() }
        try {
            $tar.Position = 0
            $reader = [System.Formats.Tar.TarReader]::new($tar, $true)
            try {
                $found = $false
                while ($null -ne ($entry = $reader.GetNextEntry())) {
                    if ($entry.Name -ceq "tinker-$triple/tinker") {
                        if ($found -or $entry.EntryType -notin @(
                            [System.Formats.Tar.TarEntryType]::RegularFile,
                            [System.Formats.Tar.TarEntryType]::V7RegularFile
                        )) {
                            throw 'The release must contain one regular executable.'
                        }
                        Copy-Limited $entry.DataStream $destination 64MB
                        $found = $true
                    }
                }
                if (!$found) { throw 'The release executable is missing.' }
            } finally { $reader.Dispose() }
        } finally { $tar.Dispose() }
    }
} finally {
    $destination.Dispose()
}
if (!$windows) {
    & chmod u+x $binary
    if ($LASTEXITCODE -ne 0) { throw 'Could not make the release executable runnable.' }
}
$null = New-Item -ItemType Directory -Path (Join-Path $env:GITHUB_WORKSPACE '.tinker/cache') -Force
Add-Content -LiteralPath $env:GITHUB_OUTPUT -Value @("directory=$directory", "binary=$binary", "artifact-id=$id")
