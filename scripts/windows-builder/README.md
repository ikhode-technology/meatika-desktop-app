# Windows builder

Builds Meatika's Windows installers (`-setup.exe` and `.msi`) on a Linux
machine with KVM. It runs a real Windows Server 2022 (Microsoft's free
evaluation, the same Windows as GitHub's `windows-2022` runners) in Docker
with [dockur/windows](https://github.com/dockur/windows), and builds there
the way `.github/workflows/build-app.yml` does.

## Set up, once

    mkdir -p ~/meatika-windows-builder/{oem,shared,storage}
    cp compose.yaml ~/meatika-windows-builder/
    cp oem/* ~/meatika-windows-builder/oem/
    cp build-windows.ps1 ~/meatika-windows-builder/shared/
    cd ~/meatika-windows-builder
    ssh-keygen -t ed25519 -N "" -f ssh_key
    sed -i "s#__SSH_PUBLIC_KEY__#$(cat ssh_key.pub)#" oem/setup-ssh.ps1
    printf 'WINDOWS_PASSWORD=%s\n' "$(openssl rand -base64 18)" > .env
    docker compose up -d

Windows downloads and installs itself (20-40 minutes); its screen is at
http://127.0.0.1:18006. It is ready when this answers:

    ssh -i ssh_key -p 2222 builder@127.0.0.1 hostname

## Build a release

    rsync -a --delete --exclude /src/target --exclude .git <repo>/native/ shared/native/
    # The keys the app is built with; the build deletes the file once read.
    printf 'MEATIKA_GOOGLE_CLIENT_ID=...\nMEATIKA_GOOGLE_CLIENT_SECRET=...\nMEATIKA_KLIPY_APP_KEY=...\n' > shared/keys.env
    ssh -i ssh_key -p 2222 builder@127.0.0.1 \
      'powershell -NoProfile -ExecutionPolicy Bypass -File \\host.lan\Data\build-windows.ps1'

The first build installs Visual Studio Build Tools, CMake, Rust, LLVM, the
Vulkan SDK, PowerShell 7, Inno Setup and WiX, and takes about an hour and a
half; later ones reuse them and the compiled crates. The script launches the
app and exports a test clip (`scripts/ci/smoke-windows.ps1`) before it
makes the installers, which land in `shared/out`.

The installers are unsigned unless a code-signing certificate is added.
