# Levanta Nano OS en QEMU.
#   .\script\qemu.ps1              abre el instalador (ISO) con red y repositorio
#   .\script\qemu.ps1 -Instalado   arranca el disco ya instalado, sin ISO ni red
#   -Disco ruta                    otro disco; si acaba en .qcow2 usa ese formato
#   -DiscoNuevo                    borra el disco antes de empezar
# Respeta NANO_QEMU y NANO_OVMF.
param(
    [switch]$Instalado,
    [string]$Disco,
    [switch]$DiscoNuevo
)

$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
$disk = Join-Path $root 'build\nano.img'
if ($Disco) { $disk = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Disco) }
$format = 'raw'
if ($disk -like '*.qcow2') { $format = 'qcow2' }

$qemu = $env:NANO_QEMU
if (-not $qemu) { $qemu = (Get-Command qemu-system-x86_64.exe).Source }
$firmware = $env:NANO_OVMF
if (-not $firmware) {
    $firmware = Join-Path (Split-Path $qemu) 'share\edk2-x86_64-code.fd'
}
if (-not (Test-Path $firmware)) { throw "No se encontro el firmware UEFI. Define NANO_OVMF." }

New-Item -ItemType Directory -Force (Join-Path $root 'build') | Out-Null
if ($DiscoNuevo -and (Test-Path $disk)) { Remove-Item $disk }
if (-not (Test-Path $disk)) {
    if ($Instalado) { throw "No existe $disk. Instala antes con .\script\qemu.ps1" }
    if ($format -eq 'qcow2') {
        $img = Join-Path (Split-Path $qemu) 'qemu-img.exe'
        & $img create -q -f qcow2 $disk 16M
        if ($LASTEXITCODE -ne 0) { throw "qemu-img no pudo crear $disk." }
    }
    else {
        $file = [IO.File]::Create($disk)
        $file.SetLength(16MB)
        $file.Close()
    }
}

$arguments = @(
    '-machine', 'q35', '-m', '256', '-cpu', 'qemu64,+rdrand', '-no-reboot', '-serial', 'stdio', '-monitor', 'none',
    '-drive', "if=pflash,format=raw,unit=0,readonly=on,file=$firmware",
    '-drive', "file=$disk,format=$format,if=none,id=d0",
    '-device', 'virtio-blk-pci,drive=d0'
)

$server = $null
Push-Location $root
try {
    if ($Instalado) {
        $arguments += @('-nic', 'none')
    }
    else {
        # Construye la ISO (y xtask) y sirve el repositorio mientras dure QEMU.
        cargo xtask build
        if ($LASTEXITCODE -ne 0) { throw 'Fallo la construccion de la ISO.' }
        if (Get-NetTCPConnection -LocalPort 8000 -State Listen -ErrorAction SilentlyContinue) {
            throw 'El puerto 8000 esta ocupado: cierra lo que lo use.'
        }
        $server = Start-Process (Join-Path $root 'target\debug\xtask.exe') -ArgumentList 'repo' `
            -WorkingDirectory $root -WindowStyle Hidden -PassThru
        $arguments += @(
            '-cdrom', (Join-Path $root 'build\nano-setup.iso'),
            '-netdev', 'user,id=n0', '-device', 'virtio-net-pci,netdev=n0'
        )
    }
    & $qemu @arguments
}
finally {
    if ($server -and -not $server.HasExited) { Stop-Process -Id $server.Id -Force }
    Pop-Location
}
