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
    [string]$DxcDllPath = "",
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
$MakePri = Join-Path $SdkBin "makepri.exe"
$SignTool = Join-Path $SdkBin "signtool.exe"
if (-not (Test-Path $MakeAppx)) { throw "makeappx.exe not found at $MakeAppx" }
if (-not (Test-Path $MakePri)) { throw "makepri.exe not found at $MakePri" }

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

# Copy pre-generated Horizon dashboard tiles and splash assets (scale-100 + scale-200)
$SrcAssetsDir = Join-Path $PSScriptRoot "Assets"
if (-not (Test-Path $SrcAssetsDir)) { throw "UWP Assets directory not found: $SrcAssetsDir" }
$AssetFiles = Get-ChildItem -Path $SrcAssetsDir -Filter "*.png" -File
if ($AssetFiles.Count -eq 0) { throw "No PNG assets found in $SrcAssetsDir" }
foreach ($f in $AssetFiles) {
    Copy-Item $f.FullName (Join-Path $AssetsDir $f.Name) -Force
}

# Verify every manifest-referenced visual asset exists in the staged Assets folder
$RequiredAssets = @(
    $manifestXml.SelectSingleNode("/m:Package/m:Properties/m:Logo", $ns).InnerText,
    $visualNode.GetAttribute("Square44x44Logo"),
    $visualNode.GetAttribute("Square150x150Logo"),
    $visualNode.SelectSingleNode("uap:DefaultTile", $ns).GetAttribute("Wide310x150Logo"),
    $visualNode.SelectSingleNode("uap:SplashScreen", $ns).GetAttribute("Image")
) | Where-Object { $_ }
foreach ($relAsset in $RequiredAssets) {
    $fullAsset = Join-Path $StageDir $relAsset
    if (-not (Test-Path $fullAsset)) {
        throw "Manifest-referenced asset missing after staging: $relAsset"
    }
}

# Build unified resources.pri (single .appx, indexing scale-100 base + scale-200 Xbox shell variants)
$PriConfigPath = Join-Path $OutDir "priconfig.xml"
$TempPriPath = Join-Path $OutDir "resources.pri"
& $MakePri createconfig /cf $PriConfigPath /dq lang-en-US_scale-100 /pv 10.0.0 /o | Out-Null
if ($LASTEXITCODE -ne 0) { throw "makepri createconfig failed with exit code $LASTEXITCODE" }
[xml]$priCfgXml = Get-Content $PriConfigPath -Raw -Encoding UTF8
$pkgNode = $priCfgXml.SelectSingleNode("/resources/packaging")
if ($pkgNode) { $null = $pkgNode.ParentNode.RemoveChild($pkgNode) }
$priCfgXml.Save($PriConfigPath)
& $MakePri new /pr $StageDir /cf $PriConfigPath /mn $stagedManifestPath /of $TempPriPath /o
if ($LASTEXITCODE -ne 0) { throw "makepri new failed with exit code $LASTEXITCODE" }
Move-Item $TempPriPath (Join-Path $StageDir "resources.pri") -Force
Remove-Item $PriConfigPath -Force -ErrorAction SilentlyContinue
Write-Host "Staged $($AssetFiles.Count) UWP visual assets + unified resources.pri"

Copy-Item $ExePath (Join-Path $StageDir "$Bin.exe") -Force

if ($WasmStdPath) {
    if (-not (Test-Path $WasmStdPath)) { throw "Provided -WasmStdPath not found: $WasmStdPath" }
    $ResolvedWasmStd = (Resolve-Path $WasmStdPath).Path
    $StagedWasmStd = Join-Path $StageDir "horizon-wasm-std.wasm"
    Copy-Item $ResolvedWasmStd $StagedWasmStd -Force
    $wasmMb = [math]::Round((Get-Item $StagedWasmStd).Length / 1MB, 2)
    Write-Host "Bundled WASM std runtime: $StagedWasmStd ($wasmMb MB)"
}

if ($FactsZipPath) {
    if (-not (Test-Path $FactsZipPath)) { throw "Provided -FactsZipPath not found: $FactsZipPath" }
    $ResolvedFacts = (Resolve-Path $FactsZipPath).Path
    $StagedFacts = Join-Path $AssetsDir "horizon-facts-26.4.1.zip"
    Copy-Item $ResolvedFacts $StagedFacts -Force
    $factsMb = [math]::Round((Get-Item $StagedFacts).Length / 1MB, 2)
    Write-Host "Bundled facts archive: $StagedFacts ($factsMb MB)"
}

if ($DxcDllPath) {
    if (-not (Test-Path $DxcDllPath)) { throw "Provided -DxcDllPath not found: $DxcDllPath" }
    $ResolvedDxc = (Resolve-Path $DxcDllPath).Path
    $StagedDxc = Join-Path $StageDir "dxcompiler.dll"
    Copy-Item $ResolvedDxc $StagedDxc -Force
    $dxcMb = [math]::Round((Get-Item $StagedDxc).Length / 1MB, 2)
    Write-Host "Bundled DXC compiler: $StagedDxc ($dxcMb MB)"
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
