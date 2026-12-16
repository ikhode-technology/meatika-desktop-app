# Builds Meatika's Windows installers inside the builder VM, the way
# .github/workflows/build-app.yml does on GitHub's windows-2022 runners.
#
#   powershell -ExecutionPolicy Bypass -File \\host.lan\Data\build-windows.ps1
#
# Reads the app from \\host.lan\Data\native and the build keys from
# \\host.lan\Data\keys.env (deleted once read); leaves the installers in
# \\host.lan\Data\out.
$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
$share = "\\host.lan\Data"
$work = "C:\b"
$env:ORT_VERSION = "1.28.0"
$env:WIX_VERSION = "6.0.2"

function Refresh-Path {
    $env:Path = [Environment]::GetEnvironmentVariable("Path", "Machine") + ";" +
        [Environment]::GetEnvironmentVariable("Path", "User") + ";$env:USERPROFILE\.cargo\bin;$env:USERPROFILE\.dotnet\tools"
}
function Check($what) { if ($LASTEXITCODE -ne 0) { throw "$what failed with $LASTEXITCODE" } }

# --- Tools, once -----------------------------------------------------------
# Long paths, as on GitHub's runners: whisper.cpp's Vulkan shaders build
# nests past Windows' old 260-character limit.
Set-ItemProperty "HKLM:\SYSTEM\CurrentControlSet\Control\FileSystem" -Name LongPathsEnabled -Value 1 -Type DWord
if (-not (Get-Command choco -ErrorAction SilentlyContinue)) {
    Write-Host "== Chocolatey"
    Invoke-Expression ((New-Object Net.WebClient).DownloadString("https://community.chocolatey.org/install.ps1"))
    Refresh-Path
}
$vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
if (-not ((Test-Path $vswhere) -and (& $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath))) {
    Write-Host "== Visual Studio 2022 Build Tools (C++)"
    choco install visualstudio2022buildtools -y --no-progress --package-parameters "--add Microsoft.VisualStudio.Workload.VCTools --includeRecommended --passive --norestart"
}
foreach ($pkg in "git", "7zip", "innosetup", "dotnet-8.0-sdk", "rustup.install", "powershell-core") {
    if (-not (choco list --local-only --exact $pkg --limit-output)) {
        Write-Host "== $pkg"
        choco install $pkg -y --no-progress
        Check "choco install $pkg"
    }
}
if (-not (choco list --local-only --exact cmake --limit-output)) {
    Write-Host "== cmake"
    choco install cmake -y --no-progress --installargs "ADD_CMAKE_TO_PATH=System"
    Check "choco install cmake"
}
Refresh-Path

# --- The source ------------------------------------------------------------
Write-Host "== Copying the app from the share"
New-Item -ItemType Directory -Force $work | Out-Null
robocopy "$share\native" "$work\native" /MIR /NFL /NDL /NJH /NJS /NP /XD target stage ffdl /XF build.log | Out-Null
if ($LASTEXITCODE -ge 8) { throw "robocopy failed with $LASTEXITCODE" }
Set-Location "$work\native"

$channel = (Select-String -Path src\rust-toolchain.toml -Pattern '^channel = "(.*)"').Matches[0].Groups[1].Value
rustup toolchain install $channel --profile minimal --target x86_64-pc-windows-msvc
Check "rustup"
$version = (Select-String -Path src\Cargo.toml -Pattern '^version = "(.*)"').Matches[0].Groups[1].Value
Write-Host "== Building Meatika $version"

$bash = "$env:ProgramFiles\Git\bin\bash.exe"
if (-not (Test-Path C:\llvm\bin\libclang.dll)) {
    & $bash scripts/ci/fetch.sh llvm-win64 llvm.exe; Check "the LLVM download"
    Start-Process -Wait -FilePath .\llvm.exe -ArgumentList "/S", "/D=C:\llvm"
    Remove-Item llvm.exe
}
$env:Path = "C:\llvm\bin;$env:Path"
$env:LIBCLANG_PATH = "C:\llvm\bin"

if (-not (Test-Path ffdl)) {
    & $bash scripts/ci/fetch.sh ffmpeg-win64 ffmpeg-win.zip; Check "the FFmpeg download"
    Expand-Archive ffmpeg-win.zip -DestinationPath ffdl
    Remove-Item ffmpeg-win.zip
}
$env:FFMPEG_DIR = (Get-ChildItem ffdl -Directory | Select-Object -First 1).FullName
$env:Path = "$env:FFMPEG_DIR\bin;$env:Path"

if (-not (Test-Path C:\VulkanSDK\Lib\vulkan-1.lib)) {
    & $bash scripts/ci/fetch.sh vulkan-sdk-win64 vulkan-sdk.exe; Check "the Vulkan SDK download"
    Start-Process -Wait -FilePath .\vulkan-sdk.exe -ArgumentList "--root", "C:\VulkanSDK", "--accept-licenses", "--default-answer", "--confirm-command", "install"
    Remove-Item vulkan-sdk.exe
}
$env:VULKAN_SDK = "C:\VulkanSDK"
$env:Path = "C:\VulkanSDK\Bin;$env:Path"

$ort = "$PWD\onnxruntime-win-x64-$env:ORT_VERSION"
if (-not (Test-Path "$ort\lib\onnxruntime.dll")) { & $bash scripts/ci/onnxruntime.sh win-x64; Check "the ONNX Runtime download" }
$env:ORT_LIB_LOCATION = "$ort\lib"; $env:ORT_PREFER_DYNAMIC_LINK = "1"; $env:ORT_DIR = $ort
$env:Path = "$ort\lib;$env:Path"

# whisper.cpp's kernels: every CPU variant plus Vulkan, nothing tuned to this VM.
$env:GGML_NATIVE = "OFF"; $env:GGML_BACKEND_DL = "ON"; $env:GGML_VULKAN = "ON"; $env:GGML_CPU_ALL_VARIANTS = "ON"
$env:GGML_AVX2 = "OFF"; $env:GGML_FMA = "OFF"; $env:GGML_F16C = "OFF"; $env:GGML_BMI2 = "OFF"

# The keys the app is built with (Google sign-in, GIFs). Read, then deleted.
if (Test-Path "$share\keys.env") {
    foreach ($line in Get-Content "$share\keys.env") {
        if ($line -match '^([A-Z_]+)=(.*)$') { Set-Item "env:$($Matches[1])" $Matches[2] }
    }
    Remove-Item -Force "$share\keys.env"
}

# A short path to target: MSVC and CMake trip over long ones. It lives
# outside the copied source so robocopy's mirror does not wipe it.
New-Item -ItemType Directory -Force C:\t | Out-Null
cmd /c "subst T: /D >nul 2>&1"
subst T: C:\t
$env:CARGO_TARGET_DIR = "T:\"

Write-Host "== cargo build"
Push-Location src
# Through cmd: Windows PowerShell turns a native program's stderr into
# errors when it is redirected, and cargo reports its progress there.
$ErrorActionPreference = "Continue"
cmd /c "cargo build --profile app -p meatika --target x86_64-pc-windows-msvc 2>&1" | Tee-Object -FilePath "$share\cargo.log"
$built = $LASTEXITCODE
$ErrorActionPreference = "Stop"
if ($built -ne 0) { throw "cargo build failed with $built" }
Pop-Location

# --- Stage (build-app.yml "Stage (Windows)") -------------------------------
$name = "Meatika-$version-windows-x86_64"
$dir = "stage\$name"
if (Test-Path stage) { Remove-Item -Recurse -Force stage }
New-Item -ItemType Directory -Force $dir | Out-Null
$bin = "T:\x86_64-pc-windows-msvc\app"
Copy-Item "$bin\meatika.exe" $dir
Copy-Item "$env:FFMPEG_DIR\bin\*.dll" $dir
Copy-Item "$ort\lib\*.dll" $dir
$built = Get-ChildItem "$bin\build\whisper-rs-sys-*\out\bin\ggml-cpu-x64.dll" | Sort-Object LastWriteTime -Descending | Select-Object -First 1
if (-not $built) { throw "whisper-rs-sys installed no ggml-cpu-x64.dll" }
Copy-Item "$($built.DirectoryName)\whisper.dll", "$($built.DirectoryName)\ggml*.dll" $dir
foreach ($module in "x64", "sandybridge", "haswell") {
    if (-not (Test-Path "$dir\ggml-cpu-$module.dll")) { throw "ggml-cpu-$module.dll is missing" }
}
if (-not (Test-Path "$dir\ggml-vulkan.dll")) { throw "ggml-vulkan.dll is missing" }
Copy-Item LICENSE, THIRD_PARTY_NOTICES.md $dir
$vs = & $vswhere -latest -products * -property installationPath
$crt = Get-ChildItem "$vs\VC\Redist\MSVC\*\x64\Microsoft.VC14*.CRT" -Directory | Sort-Object FullName -Descending | Select-Object -First 1
if (-not $crt) { throw "no Visual C++ redistributable folder under $vs" }
$dumpbin = & $vswhere -latest -products * -find "VC\Tools\MSVC\**\bin\Hostx64\x64\dumpbin.exe" | Select-Object -First 1
foreach ($pass in 1, 2) {
    foreach ($pe in Get-ChildItem $dir -File -Include *.exe, *.dll -Recurse) {
        foreach ($line in & $dumpbin /nologo /dependents $pe.FullName) {
            $dll = $line.Trim()
            if ($dll -match "\.dll$" -and (Test-Path "$($crt.FullName)\$dll") -and -not (Test-Path "$dir\$dll")) {
                Copy-Item "$($crt.FullName)\$dll" $dir
            }
        }
    }
}
Get-ChildItem $dir | Format-Table Name, Length

# --- Smoke test: launch it the way a person would ---------------------------
Write-Host "== Smoke test"
# The smoke test is written for PowerShell 7, as on the runners.
& "$env:ProgramFiles\PowerShell\7\pwsh.exe" -NoProfile -File scripts/ci/smoke-windows.ps1 -Bundle $dir
Check "the smoke test"

# --- Installers --------------------------------------------------------------
Write-Host "== Installers"
$iscc = "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe"
& $iscc "/DVersion=$version" "/DArch=x64compatible" "/DSuffix=x86_64" "/DStage=$PWD\stage\$name" "/DOut=$PWD\stage" assets\windows\meatika.iss
Check "Inno Setup"
if (-not (Get-Command wix -ErrorAction SilentlyContinue)) {
    dotnet tool install --global wix --version $env:WIX_VERSION; Check "installing WiX"
    Refresh-Path
}
wix build -arch x64 -pdbtype none -d "Version=$version" -d "Root=$PWD" -d "Stage=$PWD\stage\$name" -o "stage\$name.msi" assets\windows\meatika.wxs
Check "WiX"

New-Item -ItemType Directory -Force "$share\out" | Out-Null
Copy-Item "stage\$name-setup.exe", "stage\$name.msi" "$share\out"
Write-Host "== Done"
Get-ChildItem "$share\out" | Format-Table Name, Length
