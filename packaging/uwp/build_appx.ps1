param(
    [string]$Profile = "xbox-release",
    [string]$Target = "x86_64-uwp-windows-msvc",
    [string]$Bin = "horizon-client",
    [string]$PackageName = "HorizonRust.XboxDevMode",
    [string]$Publisher = "CN=HorizonDev",
    [string]$DisplayName = "Horizon (Minecraft Rust)",
    [string]$Version = "0.2.3.0",
    [string]$PfxPath = "",
    [string]$PfxPassword = "HorizonDevPass!",
    [string]$FactsZipPath = "",
    [string]$WasmStdPath = "",
    [switch]$SkipBuild,
    [switch]$SkipSign
)

$ErrorActionPreference = "Stop"
$RepoRoot = (Resolve-Path "$PSScriptRoot\..\..").Path
$CargoBin = "$env:USERPROFILE\.cargo\bin"
$env:PATH = "$CargoBin;$env:PATH"
$env:HORIZON_GAME_BUILD_ID = "horizon-uwp-dev"

$SdkBin = "${env:ProgramFiles(x86)}\Windows Kits\10\bin\10.0.26100.0\x64"
$MakeAppx = Join-Path $SdkBin "makeappx.exe"
$SignTool = Join-Path $SdkBin "signtool.exe"
if (-not (Test-Path $MakeAppx)) { throw "makeappx.exe not found at $MakeAppx" }

$StageDir = Join-Path $RepoRoot "target\uwp-appx-stage"
$AssetsDir = Join-Path $StageDir "Assets"
$OutDir = Join-Path $RepoRoot "target\uwp-out"
$SafePkg = ($PackageName -replace '[^A-Za-z0-9._-]', '_')
$AppxFileName = if ($PackageName -eq "HorizonRust.XboxDevMode") { "HorizonUWP_${Version}_x64.appx" } else { "${SafePkg}_${Version}_x64.appx" }
$AppxPath = Join-Path $OutDir $AppxFileName

if (-not $SkipBuild) {
    $env:CARGO_INCREMENTAL = "0"
    if (-not $env:RUSTFLAGS) {
        $env:RUSTFLAGS = "-C target-cpu=znver2"
    }
    $profileArgs = if ($Profile -eq "debug") { @() } else { @("--profile", $Profile) }
    $pkg = if ($Bin -eq "horizon-client") { "horizon-game" } else { $Bin }
    $featArgs = if ($Bin -eq "horizon-client") { @("--no-default-features", "--features", "audio,controllers,system-allocator") } else { @() }
    Write-Host "Building $Bin ($Profile) for $Target (RUSTFLAGS=$($env:RUSTFLAGS))..."
    & cargo +nightly build --manifest-path "$RepoRoot\Cargo.toml" -Z build-std=std,panic_abort --target $Target -p $pkg @featArgs @profileArgs -j 2
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed with exit code $LASTEXITCODE" }
}

$BinSubdir = if ($Profile -eq "debug") { "debug" } else { $Profile }
$ExePath = Join-Path $RepoRoot "target\$Target\$BinSubdir\$Bin.exe"
if (-not (Test-Path $ExePath)) { throw "Built executable not found: $ExePath (profile=$Profile)" }
Write-Host "Using executable: $ExePath ($([math]::Round((Get-Item $ExePath).Length / 1MB, 2)) MB)"

# Stage package files
if (Test-Path $StageDir) { Remove-Item $StageDir -Recurse -Force }
New-Item -ItemType Directory -Path $AssetsDir -Force | Out-Null
New-Item -ItemType Directory -Path $OutDir -Force | Out-Null

Copy-Item $ExePath (Join-Path $StageDir "$Bin.exe") -Force

if ($WasmStdPath) {
    if (-not (Test-Path $WasmStdPath)) { throw "Provided -WasmStdPath not found: $WasmStdPath" }
    $ResolvedWasmStd = (Resolve-Path $WasmStdPath).Path
    $StagedWasmStd = Join-Path $StageDir "horizon-wasm-std.wasm"
    Copy-Item $ResolvedWasmStd $StagedWasmStd -Force
    $wasmMb = [math]::Round((Get-Item $StagedWasmStd).Length / 1MB, 2)
    Write-Host "Bundled WASM std runtime: $StagedWasmStd ($wasmMb MB)"
}

# Generate staged AppxManifest.xml with requested identity/display parameters
[xml]$manifestXml = Get-Content (Join-Path $PSScriptRoot "AppxManifest.xml") -Raw -Encoding UTF8
$ns = New-Object System.Xml.XmlNamespaceManager($manifestXml.NameTable)
$ns.AddNamespace("m", "http://schemas.microsoft.com/appx/manifest/foundation/windows10")
$ns.AddNamespace("uap", "http://schemas.microsoft.com/appx/manifest/uap/windows10")

$identityNode = $manifestXml.SelectSingleNode("/m:Package/m:Identity", $ns)
if (-not $identityNode) { throw "Identity element missing in AppxManifest.xml" }
$identityNode.SetAttribute("Name", $PackageName)
$identityNode.SetAttribute("Publisher", $Publisher)
$identityNode.SetAttribute("Version", $Version)

$propDisplayNode = $manifestXml.SelectSingleNode("/m:Package/m:Properties/m:DisplayName", $ns)
if ($propDisplayNode) { $propDisplayNode.InnerText = $DisplayName }

$visualNode = $manifestXml.SelectSingleNode("/m:Package/m:Applications/m:Application/uap:VisualElements", $ns)
if ($visualNode -and $DisplayName -ne "Horizon (Minecraft Rust)") {
    $visualNode.SetAttribute("DisplayName", $DisplayName)
}

$stagedManifestPath = Join-Path $StageDir "AppxManifest.xml"
$utf8NoBom = New-Object System.Text.UTF8Encoding($false)
$writerSettings = New-Object System.Xml.XmlWriterSettings
$writerSettings.Encoding = $utf8NoBom
$writerSettings.Indent = $true
$xmlWriter = [System.Xml.XmlWriter]::Create($stagedManifestPath, $writerSettings)
try {
    $manifestXml.Save($xmlWriter)
} finally {
    $xmlWriter.Dispose()
}
Write-Host "Staged AppxManifest.xml: Name=$PackageName Publisher=$Publisher Version=$Version DisplayName=$DisplayName"

# Copy and resize icons from packaging/icons/hicolor/ using System.Drawing
Add-Type -AssemblyName System.Drawing
$SrcIcon = Join-Path $RepoRoot "packaging\icons\hicolor\256x256\apps\horizon.png"
if (-not (Test-Path $SrcIcon)) { throw "Source icon not found: $SrcIcon" }

function New-PaddedPng([string]$Src, [string]$Dst, [int]$W, [int]$H, [int]$LogoSize) {
    $srcImg = [System.Drawing.Image]::FromFile($Src)
    $bmp = New-Object System.Drawing.Bitmap($W, $H)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.Clear([System.Drawing.Color]::FromArgb(255, 16, 24, 40))
    $g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
    $x = [int](($W - $LogoSize) / 2)
    $y = [int](($H - $LogoSize) / 2)
    $g.DrawImage($srcImg, $x, $y, $LogoSize, $LogoSize)
    $bmp.Save($Dst, [System.Drawing.Imaging.ImageFormat]::Png)
    $g.Dispose(); $bmp.Dispose(); $srcImg.Dispose()
}

New-PaddedPng $SrcIcon (Join-Path $AssetsDir "StoreLogo.png") 50 50 40
New-PaddedPng $SrcIcon (Join-Path $AssetsDir "Square44x44Logo.png") 44 44 36
New-PaddedPng $SrcIcon (Join-Path $AssetsDir "Square150x150Logo.png") 150 150 96
New-PaddedPng $SrcIcon (Join-Path $AssetsDir "Wide310x150Logo.png") 310 150 96
New-PaddedPng $SrcIcon (Join-Path $AssetsDir "SplashScreen.png") 620 300 140

if ($FactsZipPath) {
    if (-not (Test-Path $FactsZipPath)) { throw "Provided -FactsZipPath not found: $FactsZipPath" }
    $ResolvedFacts = (Resolve-Path $FactsZipPath).Path
    $StagedFacts = Join-Path $AssetsDir "horizon-facts-26.4.1.zip"
    Copy-Item $ResolvedFacts $StagedFacts -Force
    $factsMb = [math]::Round((Get-Item $StagedFacts).Length / 1MB, 2)
    Write-Host "Bundled facts archive: $StagedFacts ($factsMb MB)"
}

# Copy VC++ UWP Store CRT runtime DLLs if available (optional sideload aid)
$MsvcRedist = Get-ChildItem "${env:ProgramFiles(x86)}\Microsoft Visual Studio" -Recurse -Filter "vcruntime140_app.dll" -ErrorAction SilentlyContinue | Where-Object { $_.FullName -match "\\x64\\" } | Select-Object -First 1
if ($MsvcRedist) {
    $dllDir = $MsvcRedist.DirectoryName
    foreach ($dll in @("vcruntime140_app.dll", "vcruntime140_1_app.dll", "msvcp140_app.dll", "concrt140_app.dll")) {
        $p = Join-Path $dllDir $dll
        if (Test-Path $p) { Copy-Item $p (Join-Path $StageDir $dll) -Force }
    }
}

Write-Host "Packing $AppxPath..."
& $MakeAppx pack /o /h SHA256 /d $StageDir /p $AppxPath
if ($LASTEXITCODE -ne 0) { throw "makeappx failed with exit code $LASTEXITCODE" }

if (-not $SkipSign) {
    if ($PfxPath) {
        if (-not (Test-Path $PfxPath)) { throw "Provided -PfxPath not found: $PfxPath" }
        $ResolvedPfx = (Resolve-Path $PfxPath).Path
        $CerPath = [System.IO.Path]::ChangeExtension($ResolvedPfx, ".cer")
        Write-Host "Reusing provided certificate: $ResolvedPfx"
    } else {
        $certStem = if ($Publisher -eq "CN=HorizonDev") {
            "HorizonDev"
        } else {
            "cert_" + ($Publisher -replace '[^A-Za-z0-9._-]', '_')
        }
        $ResolvedPfx = Join-Path $OutDir "$certStem.pfx"
        $CerPath = Join-Path $OutDir "$certStem.cer"
        $Password = ConvertTo-SecureString -String $PfxPassword -Force -AsPlainText
        if (-not (Test-Path $ResolvedPfx)) {
            Write-Host "Creating self-signed dev certificate ($Publisher)..."
            $cert = New-SelfSignedCertificate -Type Custom -Subject $Publisher -KeyUsage DigitalSignature -FriendlyName "Horizon Xbox Dev ($DisplayName)" -CertStoreLocation "Cert:\CurrentUser\My" -TextExtension @("2.5.29.37={text}1.3.6.1.5.5.7.3.3", "2.5.29.19={text}")
            Export-PfxCertificate -Cert $cert -FilePath $ResolvedPfx -Password $Password | Out-Null
            Export-Certificate -Cert $cert -FilePath $CerPath | Out-Null
        }
    }
    Write-Host "Signing $AppxPath with $ResolvedPfx..."
    & $SignTool sign /fd SHA256 /a /f $ResolvedPfx /p $PfxPassword $AppxPath
    if ($LASTEXITCODE -ne 0) { throw "signtool failed with exit code $LASTEXITCODE" }
    if (Test-Path $CerPath) { Write-Host "Certificate: $CerPath" }
}

Write-Host "DONE! Package: $AppxPath"
Get-Item $AppxPath | Select-Object FullName, @{N="SizeMB";E={[math]::Round($_.Length/1MB,2)}}
