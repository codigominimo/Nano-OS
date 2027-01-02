# Instalación modular

[English](INSTALL.md) · **Castellano**

La ISO base abre directamente el instalador. El sistema instalado arranca del disco y no necesita red.

## Reproducir el ciclo en QEMU

```powershell
cargo xtask run
```

Genera el repositorio en `build/repo`, lo sirve en `127.0.0.1:8000`, crea `build/nano.img` si no existe (16 MiB) y abre la ISO en una ventana. Se puede escribir en la ventana o en el terminal:

1. `server` cuando pregunte qué instalar.
2. `0` como disco de destino y `YES` para confirmar (`SI` si se compiló con `NANO_LANG=es`).
3. Intro para reiniciar: QEMU se cierra.

Para arrancar el disco instalado, sin ISO ni red:

```powershell
cargo xtask boot
```

Con `server`, sin tarjeta de red, `httpd` informa `no network` y el arranque termina. El instalador no escribe en un disco con datos: borra `build/nano.img` para repetir.

El mismo ciclo, automático y además sirviendo HTTP desde el disco, está en las pruebas `setup::` de `cargo xtask test`.

Por separado: `cargo xtask build` deja `build/nano-setup.iso`, que busca el repositorio en `10.0.2.2:8000` (el anfitrión visto desde QEMU), y `cargo xtask repo` lo sirve.

En Windows también se puede usar `.\script\qemu.ps1` (instalador) y `.\script\qemu.ps1 -Instalado` (disco instalado, en una ventana). `-DiscoNuevo` borra el disco antes. Con `-Disco build\nano.qcow2` se usa otro disco, en formato qcow2.

## Red

Al arrancar, la dirección, la máscara, la puerta de enlace y el DNS se piden por DHCP, tanto en el instalador como en el sistema instalado. El repositorio puede darse por nombre o por dirección:

```powershell
cargo xtask build repo.example:8000
```

La resolución de nombres está probada con un DNS de mentira y a mano en QEMU; `cargo xtask test` solo comprueba el caso de un nombre que no existe, para no depender de Internet. `cargo xtask repo` solo escucha en este equipo; con `--lan`, en toda la red local.

## HTTPS

Al repositorio solo se llega por TLS 1.3 (`TLS_AES_128_GCM_SHA256`, intercambio de claves en P-256). No hay HTTP sin cifrar. El kernel no lee certificados: exige que el servidor demuestre tener la clave privada cuya parte pública se fijó al compilar (`NANO_TLS_KEY`, un archivo de 32 bytes con una clave P-256; sin él, una clave de desarrollo pública). Cambiar la clave obliga a generar medios nuevos.

`cargo xtask repo` es el servidor de desarrollo; su proveedor TLS (`rustls-rustcrypto`) se declara no apto para producción. En un despliegue real, pon delante un servidor como Caddy o nginx con tu clave, que ofrezca TLS 1.3 y ECDSA P-256.

TLS necesita aleatoriedad de verdad: RDRAND del procesador o un dispositivo `virtio-rng`. Sin ninguno, la descarga falla con `NoEntropy` (`no randomness source` en ARM64 y RISC-V). `cargo xtask` arranca QEMU con RDRAND en x86-64; en ARM64 y RISC-V añade `-device virtio-rng-pci`.

## ARM64 y RISC-V

Genera un disco que arranca por UEFI y abre un instalador **por el puerto serie**: enseña los discos, pide el número, el [formato de la partición de datos](#partición-de-datos) y después `YES`. Un disco con datos solo se borra si escribes `ERASE` (`BORRAR` en castellano), y sin respuesta el arranque se queda esperando. La dirección es la del repositorio vista desde la máquina (`10.0.2.2` desde QEMU), y ha de ser IPv4:

```powershell
cargo xtask virt arm64 media 10.0.2.2:8000
```

```powershell
cargo xtask repo
```

El disco queda en `build/nano-setup-arm64.img` (con `riscv64`, en `build/nano-setup-riscv64.img`). El repositorio hace falta para instalar y en cada arranque posterior. Solo probado en las máquinas `virt` de QEMU con `acpi=off`, con disco y red virtio para el instalador.

## Probar en un PC real

La instalación se ha probado en un equipo: una tableta Medion (Intel Atom Cherry Trail) con eMMC de 32 GB declarada en ACPI, instalando `core` desde la imagen live; reinicia desde la eMMC. La imagen live también arranca en un portátil x86-64, hasta el escritorio y con teclado USB. Hacen falta un PC x86-64 con UEFI y **Secure Boot desactivado**, red por cable (Intel o Realtek) al mismo router que este equipo y una memoria USB para arrancar.

1. Genera los archivos con la dirección de este equipo en la red local (la que muestra `ipconfig`):

   ```powershell
   cargo xtask build 192.168.1.10:8000
   ```

2. Copia el **contenido** de `build/usb` (la carpeta `EFI`) a la raíz de una memoria USB en FAT32. No hace falta formatearla ni escribir la ISO. `cargo xtask build` y `run` vuelven a generar esa carpeta.
3. Sirve el repositorio y deja la orden abierta. Si Windows pregunta, permite el acceso solo en redes privadas:

   ```powershell
   cargo xtask repo --lan
   ```

4. Arranca el PC desde la memoria (menú de arranque del firmware, entrada UEFI), mejor sin concentradores USB de por medio (solo se han probado en QEMU).

**Primera prueba, sin escribir nada:** llega hasta la lista de discos y apaga antes de confirmar. Anota qué red, teclado y discos aparecen.

**Instalar:** usa otra memoria USB como destino. Un disco vacío (principio y final a cero) solo pide `YES`; uno con datos lo avisa y pide escribir `ERASE` (`BORRAR` en castellano), y **se pierde todo lo que contenga**; comprueba bien el número.

El sistema no escribe registro en el disco: si algo falla, haz una foto de la pantalla. Los mensajes del arranque (también pánicos y excepciones) salen en ella, y el instalador lista los identificadores PCI de discos, red y USB. Lo que ocurra antes de saltar al kernel, o entre activar sus páginas y mapear la pantalla, no se ve. En los sistemas instalados, los programas toman después la pantalla.

## Actualizar un sistema instalado

Arranca el medio de instalación con red y repositorio y, donde pregunta qué instalar, escribe `update`. Descarga las versiones del catálogo firmado para los controladores y módulos ya elegidos, y pide `YES` antes de escribir. Si no hay cambios no escribe, y rechaza versiones anteriores a las instaladas (`Downgrade`).

- **El kernel** también se actualiza desde el repositorio, solo en discos con cargador. Con `NewerMedium`, genera un medio de instalación nuevo.
- La versión nueva se escribe aparte y se **prueba en el siguiente arranque**: si no llega a confirmarse, se vuelve a la anterior (ver [vuelta atrás](KERNEL-UPDATE.es.md)). Si se cuelga, reinicia a mano. En discos sin cargador se sustituye en el sitio y un corte puede dejarlos sin arrancar.
- Los discos instalados antes de esta función no tienen holgura en la partición: si la versión nueva ocupa más, falla con `TooSmall` y hay que reinstalar.
- Solo x86-64.

## Módulos y macromódulos

Cada módulo declara sus datos en `crates/modules/<nombre>/module.nmf`; los controladores, en `crates/modules/drivers/<área>/<nombre>/`:

```
[module]
name = httpd
version = 0.1.0
kind = service          # service o driver
arch = x86_64
abi = 4                 # llamadas al sistema, o interfaz de controladores
delivery = package       # controlador del repositorio; si falta, va en la ISO
depends = logger>=0.1.0
hardware = 1af4:1041    # solo controladores: fabricante:dispositivo PCI
class = 01.06.01        # o clase.subclase.interfaz, para estándares
```

Un macromódulo (`crates/macro-modules/<nombre>.nmm`) solo lista módulos:

```
[macro]
name = server
modules = httpd
session = console       # qué abre el sistema: console o desktop
```

El código de los servicios sigue en `crates/nano-user/src/bin`. Un controlador incluido en la ISO vive en `crates/nano-boot/src/modules`, y la versión y dependencias de su manifiesto deben coincidir con las del kernel; uno del repositorio tiene su propio crate junto al manifiesto.

El catálogo es la unión de los manifiestos, firmada. El instalador añade los controladores del hardware detectado, resuelve dependencias (cada módulo una vez) y descarga solo los paquetes que el medio no trae. Comprueba la firma del catálogo y de cada paquete, y que nombre y versión sean los pedidos.

## Controladores del repositorio

Un controlador del repositorio es un PE reubicable firmado como paquete de controlador (un programa no puede hacerse pasar por uno). Habla con el kernel por la interfaz versionada de `crates/nano-driver`, no por la ABI de Rust.

Tras leer el catálogo, el instalador busca los que piden los dispositivos detectados, los toma del medio o los descarga, comprueba firma, nombre y versión y los carga antes de enumerar los discos. Al instalar los copia a `EFI/NANO/DRIVERS`; en cada arranque los lee el firmware UEFI, de modo que el controlador del disco no necesita estar en el kernel.

Corren con todos los privilegios: un fallo en uno detiene el sistema. Con IOMMU, su DMA queda limitado a la memoria que piden. Su zona de código se puede escribir a través del mapa de identidad.

| Controlador | Para | Probado en |
| --- | --- | --- |
| `virtio-blk` | discos de máquinas virtuales | QEMU |
| `ahci` | discos SATA | QEMU |
| `nvme` | SSD NVMe (primer espacio de nombres, bloques de 512 bytes) | QEMU |
| `sdhci` | tarjetas SD y eMMC en controladores SDHCI, por PCI o declarados en ACPI (primera ranura; el arranque desde ellas depende del firmware) | QEMU; eMMC por ACPI en una tableta Medion |
| `ufs` | almacenamiento UFS por PCI; con bloques de 4 KiB el firmware no arrancará lo instalado | QEMU |
| `usb-storage` | discos y memorias USB (conectados al encender a un puerto xHCI o a un concentrador; sectores de 512 bytes, hasta 2 TiB) | QEMU |
| `virtio-scsi` | discos de máquinas virtuales y nubes | QEMU |
| `ide` | discos IDE/PATA y SATA en modo compatible, por PIO (lento; solo x86-64) | QEMU |
| `pvscsi` | discos paravirtuales de VMware | QEMU (su firmware no arranca de ellos) |
| `megaraid` | discos lógicos de LSI MegaRAID SAS 1078 y 2108 | QEMU (su firmware no arranca de ellos) |
| `mptsas` | LSI SAS 1064 y 1068 | QEMU (su firmware no arranca de ellos) |
| `i6300esb` | watchdog Intel 6300ESB: reinicia el equipo si el kernel deja de responder unos 20 s con programas en marcha (solo x86-64) | QEMU: `i6300esb` |
| `hda` | Intel HD Audio: hace sonar un tono corto al arrancar; los programas todavía no pueden reproducir sonido (solo x86-64) | QEMU: `intel-hda` |

Ninguno se ha probado en hardware real. En un equipo con disco, el instalador escribe en el que elijas.

## Qué incluye la ISO base

Kernel, los controladores virtio de bus, red y aleatoriedad, las tarjetas de red Intel, Realtek, PCnet y vmxnet3, la red USB CDC-ECM y RNDIS, teclado y ratón USB (xHCI) y PS/2, consola (serie y pantalla), detección de PCI/ACPI, cliente de red e instalador. Ningún paquete, servidor HTTP ni escritorio. Ningún controlador de disco.

| Red en la ISO | Tarjetas | Probado en |
| --- | --- | --- |
| `virtio-net` | máquinas virtuales | QEMU |
| `intel-net` | e1000 y e1000e (incluidas I217, I218 e I219), 82576, I210, I350, I225 e I226 | QEMU: `e1000`, `e1000e`, `igb` |
| `intel-net-virt` | las mismas tarjetas Intel en ARM64 y RISC-V; tiene que ir en el medio | QEMU: `e1000`, `igb` |
| `realtek-net` | 8139C+, 8168/8111, 8125 y 8126 | QEMU: `rtl8139` |
| `realtek-net-virt` | las mismas Realtek en ARM64 y RISC-V; tiene que ir en el medio | QEMU: `rtl8139` |
| `pcnet` | AMD PCnet-PCI (VirtualBox y máquinas virtuales antiguas) | QEMU: `pcnet` |
| `vmxnet3` | paravirtual de VMware | QEMU: `vmxnet3` |
| `vmxnet3-virt` | la misma en ARM64 y RISC-V; tiene que ir en el medio | QEMU: `vmxnet3` |
| `usb-input` | red por USB: adaptadores CDC-ECM y RNDIS (móviles Android compartiendo conexión), directos o tras un concentrador | QEMU: `usb-net`, en los dos modos |

Las I219, I225/I226 y todas las Realtek gigabit y de 2,5 gigabit **no se han probado**: QEMU no las emula. Con varias tarjetas se usa la primera que consigue dirección; sin cable, cada una retrasa el arranque unos segundos.

## Teclado y ratón USB

`usb-input` maneja el controlador xHCI (USB 2 y 3) y los teclados y ratones con protocolo de arranque. Probado en QEMU, no en hardware real.

Solo ve lo conectado al encender, directamente o tras concentradores (hasta cinco niveles); no hay conexión en caliente. De los concentradores solo se ha probado el de QEMU (USB 1.1): los de USB 2 y 3 están sin probar. La distribución del teclado (PS/2 y USB) es la estadounidense; la española se elige en la consola con `loadkeys es` (se recuerda) o al compilar con `NANO_KEYBOARD=es`. La española escribe ñ, ç, ¿, ¡, ·, º, ª y compone tildes y diéresis con sus teclas muertas; € no.

Otros controladores de entrada que van en la ISO, solo en x86-64 y probados solo en QEMU:

| Controlador | Dispositivos |
|---|---|
| `virtio-input` | teclado, ratón y tableta de máquinas virtuales |
| `usb-input` | también punteros absolutos: tabletas USB y consolas remotas que describa su descriptor de informe HID |
| ratón de VMware | puntero absoluto de VMware, VirtualBox y QEMU; solo se usa mientras un programa tiene la pantalla |

## Pantalla

Se usa la pantalla tal como la deja el firmware. `virtio-gpu`, incluido en la ISO, la sustituye en las máquinas virtuales que tienen esa tarjeta, con la resolución que pide el anfitrión (1024x768 si no pide ninguna o pide más de 16 MiB de imagen). Es la única forma de tener imagen donde el firmware no deja una pantalla lineal, como con `virtio-gpu-pci`. Solo x86-64 y probado solo en QEMU; la resolución no se cambia en marcha.

## Apagado y reloj

Van en el kernel, solo en x86-64:

- **Botón de encendido:** apaga el equipo por ACPI. El instalador no lo atiende mientras trabaja.
- **Reinicio:** usa el registro que declara la placa y, después, el controlador de teclado y el puerto 0xCF9.
- **Reloj:** al arrancar se escribe en la consola la fecha y hora del reloj de la placa (`NANO time=`), tal como está guardada: UTC u hora local. La consola la enseña con `date`, tomándola como UTC; las aplicaciones todavía no pueden leerla.

El watchdog es un controlador del repositorio (tabla de arriba). Probado en QEMU, no en hardware real.

## Perfiles y consola

| Perfil | Qué instala | Abre |
|---|---|---|
| `core` | solo el kernel y los controladores | la consola |
| `server` | `httpd`, `secmon` | la consola |
| `desktop` | `desktop` | el escritorio |
| `ids` | `secids`, `secmon` | - |

Se pueden elegir varios; `desktop` gana a la consola. La consola (`usuario@nanoos:~$ `) es parte del kernel, con [órdenes como las de Linux](CONSOLE.es.md) (`help` las enumera), por el puerto serie y, en x86-64, en pantalla con teclado PS/2, USB o virtio. Funciona junto a los servicios, y aparece cuando el escritorio se cierra, falla o no tiene pantalla. A un escritorio colgado sin fallar solo lo detiene su límite de CPU. Las selecciones sin ninguno de estos tres perfiles (módulos sueltos, `monitor`, `ai`) se comportan como antes: el sistema termina cuando sus programas.

El escritorio tiene una barra con un lanzador de tres ventanas: un terminal, notas (abierta al empezar) e información. Las ventanas se arrastran por el título, suben al pulsarlas y se cierran con su botón; la de encima recibe el teclado. El terminal ejecuta las órdenes de la consola (`exit` cierra el escritorio). `Esc` cierra el escritorio y deja la consola.

Los perfiles se pueden cambiar después sin reinstalar: arranca el instalador y responde `anadir desktop` o `quitar server` en lugar de una lista (en inglés, `add` y `remove`). Se conserva el kernel del disco, así que el medio debe traer la misma versión (si no, actualiza antes); en x86-64 el cambio se prueba en el siguiente arranque y se deshace si falla. Quitar todos los perfiles deja `core`. En ARM64 y RISC-V la reescritura no es atómica.

En ARM64 y RISC-V el instalador pregunta qué perfiles instalar: `core` (por defecto), `server` y `desktop`; quedan anotados en el disco instalado. `httpd`, `desktop` y `logger` se ejecutan como programas de usuario, tomados del disco instalado si el medio los traía y, si no, descargados del repositorio firmado en cada arranque. La consola está en el puerto serie y, con `virtio-gpu`, en pantalla; admite un teclado `virtio`, y el escritorio además un ratón o tableta `virtio`. Allí se manejan también los teclados USB en un controlador xHCI (probado en QEMU; el ratón, sin ejecutar); no hay entrada PS/2 ni otra pantalla. `gaming` aún no está definido.

## Medios sin conexión

```powershell
cargo xtask iso server
```

El perfil es `base` (sin paquetes: se descargan), `core`, `server` o `desktop`. Genera `build/nanoos-server-offline.iso` para x86-64 y `build/nanoos-server-offline-arm64.img` y `-riscv64.img` (discos FAT, no ISOs) para las otras dos, todos desde los mismos manifiestos. Con ellos se instala sin red. El medio sirve también para `anadir` y `quitar` en un disco instalado. No hay medio sin conexión para `ai` (su modelo no va empaquetado) ni `gaming`.

## Lo que todavía no hace

- **Se confía en el repositorio por su clave, no por certificados.** La descarga usa TLS 1.3 contra la clave P-256 fijada al compilar, así que no se puede usar directamente un servidor público como GitHub. Ver [HTTPS](#https).
- La concesión DHCP no se renueva. Del DNS solo se usan el primer servidor y direcciones IPv4. Ninguno de los dos va autenticado.
- En ARM64 y RISC-V hay además teclado de matriz por GPIO (`gpio-matrix-keypad` en el árbol de dispositivos, sobre un GPIO PL061, hasta 8x8). Nunca se ha ejecutado en ningún equipo; QEMU no trae uno.
- Teclados: PS/2, USB (protocolo de arranque y descriptor de informe, incluidos los NKRO y los receptores de teclados inalámbricos), virtio y el puerto serie. Los teclados y punteros HID por I2C (controladores Intel LPSS) son nuevos y **no están validados**: solo se han probado contra un controlador simulado. De los acelerómetros Kionix solo se anota una lectura al arrancar (la pantalla no gira sola); el códec NAU8824 solo se identifica; el chip de batería AXP288 no se toca, porque su bus se comparte con el procesador. También escritos pero nunca ejecutados en ningún equipo: el teclado SPI de Apple de los MacBook de 2016-2017, y los teclados y ratones Bluetooth clásicos con adaptadores USB en xHCI (se emparejan en cada arranque; no hay Bluetooth LE, y los adaptadores que piden firmware del fabricante no funcionarán).
- También se atienden teclados y ratones en controladores UHCI, OHCI y EHCI (solo teclado, ratón y concentradores, sin almacenamiento y conectados antes de encender). Este código todavía no se ha probado.
- No hay sonido para los programas, ni en los portátiles cuyo audio pide un firmware de DSP firmado (Intel SST/SOF). Los dispositivos I2C y SPI declarados se listan al arrancar (`NANO acpi.i2c=...`).
- No hay Wi-Fi. De red por USB solo CDC-ECM y RNDIS: no los adaptadores que piden un controlador del fabricante, ni CDC-NCM. El móvil debe estar ya compartiendo la conexión al encender el equipo. De RAID por hardware solo MegaRAID 1078 y 2108; los discos tras Intel VMD y los de un RAID de Intel (cada uno suelto) solo se han probado simulados. De las controladoras SCSI se ven los ocho primeros destinos (LUN 0); en la BIOS el almacenamiento debe estar en modo AHCI o NVMe. Los lectores de tarjetas USB no son SDHCI: van por `usb-storage`.
- No se pueden cargar controladores desde USB.
- No se leen paquetes desde USB; «paquetes locales» significa incluidos en la propia ISO.
- El macromódulo `ai` necesita el modelo en el medio: la ISO base no puede instalarlo.
- No hay SSH: `server` es solo el servidor HTTP estático.
- La firma y TLS usan claves de desarrollo públicas salvo que se definan `NANO_SIGNING_KEY` y `NANO_TLS_KEY`.
- Hardware real: solo la imagen live en un portátil x86-64, donde arranca hasta el escritorio y funciona el teclado USB. La instalación, solo en una tableta Medion (Cherry Trail, eMMC).

## Imagen en vivo

`cargo xtask iso live` genera `nanoos-live.iso`, `nanoos-live-arm64.img` y
`nanoos-live-riscv64.img`. No abren el instalador ni escriben por su cuenta en
ningún disco. En x86-64 la imagen arranca en la consola; con
`cargo xtask iso live desktop`, en el escritorio. Las de ARM64 y RISC-V
arrancan en el escritorio, que necesita una pantalla virtio-gpu; sin ella queda
la consola serie.

En x86-64 la sesión live tiene un volumen en memoria, `/0`, con una octava
parte de la memoria libre: ahí quedan archivos, scripts y usuarios, que se
pierden al apagar. Los discos del equipo van detrás, como `/1`, `/2`..., y
tú puedes escribir en ellos.

La imagen de x86-64 lleva además el perfil `server`: `httpd` y `secmon` corren
desde el arranque (sin red, `httpd` lo dice).

### Instalar desde la sesión live

Como administrador, escribe `setup-nano`. Cierra la sesión y abre el
instalador del mismo medio, sin red: elige qué instalar (`server`, o `core`
para la consola sola), el disco y el formato, y confirma con `SI` en
castellano o `YES` en inglés (`BORRAR` o `ERASE` si el disco tiene datos).
El disco del medio live se señala y se rechaza. El escritorio no va en este
medio.

Para arrancarlo desde una memoria USB, copia el contenido de `build/usb-live`
a una formateada en FAT32. O graba `nanoos-live.iso` tal cual en la memoria
con balenaEtcher, `dd` o Rufus en modo **imagen DD** (en modo ISO no arranca).
De las dos formas se borra la memoria, y el instalador se niega a instalar
encima. Una memoria preparada con Ventoy **todava no** se reconoce como
medio live: no la elijas como destino. Instalar desde la live, con la imagen de
CD y con una memoria USB, solo se ha probado en QEMU.

## Partición de datos

Si el disco tiene sitio (unos 50 MiB o más en total), el instalador formatea lo que queda tras el
sistema y ahí se guardan usuarios, aplicaciones y archivos: es `/0` en la consola si no hay
otro volumen antes. Las actualizaciones y los cambios de perfil no la tocan. No hay tamaño máximo de sistema: cada
partición de sistema recibe 1/64 del disco, o el doble de lo que ocupa si es más, y el resto es para datos. Los
discos pequeños y los ya instalados quedan como antes: para tenerla hay que reinstalar.

El instalador pregunta el formato: **exFAT** (por defecto: Windows, Linux y macOS lo leen y escriben, y no tiene un límite práctico de tamaño) **FAT32** (hasta 2 TiB, archivos de menos de 4 GiB), **NTFS** (se crea como versión 1.2, que Windows actualiza al montarlo; comprobado con las herramientas NTFS de Linux, todavía no con Windows) o **ext4** (hasta 16 TiB, sin diario ni sumas). En discos de menos de 100 MiB no pregunta y usa exFAT.

## Archivos

Las órdenes, los usuarios y los permisos están en la [consola](CONSOLE.es.md). El sistema lee y escribe FAT32, exFAT, ext2, ext3, ext4 y NTFS; los volúmenes aparecen como `/0`, `/1`… dentro de `/`.

- En FAT32 los nombres largos se limitan a ASCII.
- Se pueden crear y borrar carpetas en todos los formatos. En ext, no dentro de un directorio indexado grande.
- En exFAT no escribe en un volumen marcado como sucio. En NTFS no escribe en un volumen sucio o hibernado, ni en archivos comprimidos o cifrados.
- En ext se niega a escribir en un volumen que no se desmontó bien o que usa características que no puede mantener coherentes, y no puede añadir archivos a directorios indexados grandes; no usa el diario, así que un corte de luz al escribir puede dejar errores para `e2fsck`.
- El volumen 0 puede ser la partición de arranque de otro sistema.
