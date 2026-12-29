# Nano Hardware

[English](HARDWARE.md)

Inventario de lo que hay, matriz de viabilidad y plan del subsistema de controladores. La arquitectura del apartado 3 es el objetivo y no está toda hecha; el estado de cada etapa está en el apartado 4.

Cómo leer las pruebas: **QEMU** = probado en máquina virtual según las pruebas y documentos del repositorio; **sin ejecutar** = el código existe y nunca ha corrido contra ese hardware; **físico** = comprobado en una máquina real.

## 1. Estado actual

### Infraestructura

| Pieza | Hay | Falta |
|---|---|---|
| PCI | enumeración con puentes; asignación de BAR en ARM64/RISC-V; MSI y MSI-X | espacio extendido de PCIe (solo 256 bytes) |
| USB | xHCI, UHCI, OHCI, EHCI, concentradores | conexión en caliente; solo x86-64 |
| ACPI | tablas, inventario de I2C y SPI, base de los controladores I2C que rellena el firmware (no validado) | intérprete AML, energía por dispositivo |
| Árbol de dispositivos | RAM, reservas, PCI, teclado de matriz | enumeración general |
| I2C, SPI, GPIO | DesignWare I2C y SPI de Intel LPSS, matriz sobre PL061 | un bus común |
| SDIO | nada | todo |
| Interrupciones | temporizador; MSI y MSI-X (x86-64, ARM64, RISC-V con AIA), líneas por IOAPIC o PIC (x86-64), GIC y PLIC; discos, red cableada y virtio-net, xHCI | líneas 16-23 (piden AML); teclado, ratón y pantalla virtio sondean; sin probar en hardware real |
| DMA | cada controlador pide marcos y da direcciones físicas; con IOMMU (VT-d, SMMUv3, RISC-V), un controlador cargable solo alcanza los suyos | los integrados en el kernel ven toda la RAM; AMD-Vi; sin probar en hardware real |
| Recursos | `map_mmio` mapea lo que se le pida | reparto y detección de conflictos |
| Controladores cargables | PE o ELF firmados, ABI 6 | dan disco, red y watchdog; registran parada e interrupción; corren con todo el privilegio |
| Manifiestos | nombre, versión, tipo, arquitecturas, ABI, dependencias, `hardware` o `class`, identificadores, fabricante, capacidades, limitaciones y estado de las pruebas | ningún controlador declara firmware |
| Repositorio e instalador | catálogo firmado, descarga según lo detectado, HTTPS | firmware como paquete |

### Controladores existentes

| Controlador | Cómo va | x86-64 | ARM64 | RISC-V |
|---|---|---|---|---|
| virtio-blk, ahci, nvme, sdhci (SD y eMMC), virtio-scsi, pvscsi, megaraid, mptsas | cargable | QEMU | QEMU | QEMU |
| ide | cargable | QEMU | no | no |
| usb-storage | cargable | QEMU | sin ejecutar | sin ejecutar |
| hda (solo un pitido), i6300esb | cargable | QEMU | no | no |
| virtio-net, virtio-gpu, virtio-input, virtio-rng | en el kernel | QEMU | QEMU | QEMU |
| intel-net | en el kernel (cargable `intel-net-virt` fuera de x86-64) | QEMU (e1000, e1000e, igb) | QEMU (e1000, igb) | QEMU (e1000, igb) |
| realtek-net | en el kernel (cargable `realtek-net-virt` fuera de x86-64) | QEMU (rtl8139); gigabit sin ejecutar | QEMU (rtl8139) | QEMU (rtl8139) |
| vmxnet3 | en el kernel (cargable `vmxnet3-virt` fuera de x86-64) | QEMU | QEMU | QEMU |
| pcnet, red USB (CDC-ECM, RNDIS) | en el kernel | QEMU | no (la red USB, sin ejecutar) | no (la red USB, sin ejecutar) |
| PS/2, USB HID, punteros HID | en el kernel | QEMU; teclado USB físico en un portátil | QEMU (solo teclado USB) | QEMU (solo teclado USB) |
| UHCI, OHCI, EHCI, SPI de Apple, Bluetooth clásico | en el kernel | sin ejecutar | no | no |
| I2C-HID | en el kernel | **no validado**: solo controlador simulado | no | no |
| Matriz por GPIO | en el kernel | no | sin ejecutar | sin ejecutar |
| Framebuffer GOP | firmware | QEMU y físico | no | no |

Conclusión: el almacenamiento, el USB y las tarjetas Intel, Realtek y vmxnet3 ya son portables; PCnet, que usa puertos de entrada/salida, se queda en x86-64.

## 2. Matriz de viabilidad

Viabilidad: **A** especificación pública y estándar; **B** documentación suficiente pero por modelo; **C** difícil: firmware propietario o documentación parcial.

| Familia | Viabilidad | Esfuerzo | Observaciones |
|---|---|---|---|
| NVMe, AHCI, IDE, USB Mass Storage, SDHCI/eMMC | A | hecho; mejoras | colas, interrupciones, portar USB |
| xHCI, EHCI, OHCI, UHCI, HID | A | medio | hecho en x86-64; portar y probar en físico |
| Intel y Realtek Ethernet | B | bajo | portar; probar gigabit en físico |
| USB Audio, AC97 | A | medio | antes hace falta una interfaz de audio para programas |
| Intel HDA | A/B | medio-alto | cada códec tiene sus detalles; los portátiles con DSP firmado, C |
| PS/2, I2C-HID, táctil, touchpad | A/B | medio | I2C-HID necesita prueba física y mejor ACPI |
| ACPI (AML), PCIe | A | alto | un intérprete AML desbloquea portátiles (energía, GPIO, tapa, batería) |
| I2C, SPI, GPIO | B | medio | por controlador de cada fabricante |
| SDIO | A | medio | necesario para muchas tablets; sirve sobre `sdhci` |
| Bluetooth | B | alto | HCI es estándar; casi todos los chips piden firmware; no hay BLE |
| Wi-Fi | C | muy alto | pila 802.11 y WPA2/WPA3 común, más un controlador y firmware por chip |
| Framebuffer / GOP | A | hecho | sirve para cualquier gráfica UEFI, sin aceleración |
| Intel Graphics | B | muy alto | manuales públicos; empezar por cambio de modo y pantalla externa |
| AMD Graphics | C | muy alto | documentación parcial y firmware obligatorio |
| NVIDIA Graphics | C | extremo | firmware GSP; solo GOP a medio plazo |

## 3. Arquitectura propuesta

```
Buses (PCI, USB, ACPI, FDT, I2C, SPI, SDIO)   descubren
        │
Registro de dispositivos (nano-kernel)        identifica, asigna recursos, empareja
        │  ABI de controlador
Controladores (enlazados o cargados)          dan: disco, red, entrada, pantalla, audio, bus
        │
Kernel: discos, red, consola, gráficos
```

**Identificador común**, en manifiestos, catálogo y consola: `pci:8086:15be`, `pci-class:01.08.02`, `usb:0bda:8153`, `usb-class:03.01.01`, `acpi:PNP0C50`, `sdio:02d0:a9a6`, `fdt:arm,pl061`.

**Dispositivo**: identificador, padre, recursos (MMIO, puertos, interrupciones, GPIO), estado (libre, con controlador, fallido, sin soporte y por qué) y capacidades.

**ABI de controlador**, ampliando `nano-driver`:

- `start`, `stop` y `remove`, para poder retirar lo que se deje;
- solo los recursos de su dispositivo, no `map_mmio` libre;
- `dma_alloc` y `dma_map` por dispositivo, para que una IOMMU pueda imponerlo después sin cambiar los controladores;
- registro de interrupciones, con sondeo como alternativa;
- petición de firmware por nombre, firmado y con su licencia;
- interfaces de disco, red, entrada, pantalla y audio.

**Manifiesto**: se añade `vendor`, `firmware`, `capabilities`, `limits` y `tested = x86_64:qemu x86_64:hw`. Una arquitectura sin entrada en `tested` no se anuncia como compatible.

**Seguridad**: sin IOMMU no hay aislamiento real frente a DMA, así que sacar controladores a procesos viene **después** de ella (VT-d, AMD-Vi, SMMUv3, IOMMU de RISC-V). Mientras tanto: firma obligatoria, un solo dueño por dispositivo, recursos acotados y validación de lo que devuelve el hardware.

## 4. Etapas

Cada etapa acaba con pruebas en el anfitrión y en QEMU en las tres arquitecturas, y prueba física cuando la haya.

| Etapa | Entrega | Archivos principales |
|---|---|---|
| 1 | Registro de dispositivos, identificador común, orden `lshw` con lo no soportado | nuevo `nano-kernel/src/device.rs`; `pci.rs`, `module.rs`, `catalog.rs`, `commands.rs`, `nano-boot/src/hardware.rs`, `nano-virt/src/devices.rs`, los `module.nmf` |
| 2 | ABI 5: recursos, DMA, ciclo de vida, interfaces de red y entrada | `nano-driver`, `nano-boot/src/loader.rs`, `nano-virt/src/repo.rs`, controladores de disco |
| 3 | Sacar red y USB de `nano-boot` a controladores portables | `nano-boot/src/modules/*`, `crates/modules/drivers/{network,usb}` |
| 4 | Interrupciones: IOAPIC y MSI, GIC, PLIC | `nano-boot`, `nano-virt`, `acpi.rs`, `fdt.rs` |
| 5 | IOMMU | `nano-kernel`, ambas plataformas |
| 6 | Portátiles y tablets: AML, I2C-HID físico, SDIO, audio | según el inventario de cada equipo |
| 7 | Wi-Fi para un primer chip documentado, sobre una pila común | tras las etapas 2, 4 y 6 |

La etapa 1 está hecha: `lshw` lista cada dispositivo PCI con su controlador (`-v` añade las direcciones de las BAR y la línea de interrupción), y los USB, I2C y SPI sin él. Los manifiestos llevan identificadores `pci:` y `pci-class:` y, en los controladores, `vendor`, `capabilities`, `limits` y `tested`; `firmware` se admite, pero ningún controlador lo necesita todavía. Las versiones anteriores no pueden leer un catálogo con estos campos. No se ha hecho: los tamaños de las BAR ni la detección de conflictos (van con la etapa 2).

Etapa 2, hasta ahora: un controlador cargable solo puede mapear las BAR de su dispositivo y escribir en su propia configuración; `lshw -v` muestra la memoria DMA que pidió cada uno; y la interfaz de controladores 5 permite pedir que lo llamen antes de apagar o reiniciar (lo hacen NVMe y el watchdog 6300ESB), tras lo cual el kernel quita el permiso de DMA a todos los dispositivos con controlador. Un controlador cargable también puede entregar una tarjeta de red al kernel; `intel-net-virt` es el primero, para tarjetas Intel en ARM64 y RISC-V, **sin ejecutar**: tiene que ir en el medio de instalación y no puede descargarse a sí mismo. El controlador xHCI (teclados, ratones y red USB) vive ahora en `nano-driver` y va enlazado en los dos kernels, porque la entrada va en la ISO; por eso no se ha añadido una interfaz de entrada cargable. En ARM64 y RISC-V **no se ha ejecutado nunca**, y allí la red y los discos USB no están conectados. Pendiente: retirar un controlador en marcha, registro de interrupciones y petición de firmware. Sin IOMMU, esto no impide que un dispositivo llegue a memoria que no se le dio.

Etapa 3: las tarjetas de red viven en `nano-driver`; en ARM64 y RISC-V son controladores cargables que van en el medio de instalación (`intel-net-virt`, `realtek-net-virt`, `vmxnet3-virt`), probados en QEMU sirviendo una web. x86-64 las sigue llevando enlazadas, porque las necesita para descargar. `cargo xtask nics` ejecuta solo estas pruebas.

Etapa 4: la interfaz de controladores 6 añade `wait`, que duerme hasta la siguiente interrupción. Así esperan NVMe, AHCI, IDE, virtio-blk, virtio-scsi, PVSCSI, LSI (mptsas), MegaRAID, SD/eMMC y el controlador xHCI; las tarjetas de red avisan al recibir, para despertar al kernel. x86-64 usa MSI o MSI-X y, si no, la línea ISA por el IOAPIC (o el PIC si no lo hay); ARM64, MSI y MSI-X por GICv2m o INTx; RISC-V, INTx por el PLIC o, con `aia=aplic-imsic`, APLIC e IMSIC. Probado en QEMU (`cargo xtask disks`, `nics`, `irqs`). `irqs` comprueba la entrega de NVMe, AHCI y virtio-blk; `disks`, la de virtio-scsi, PVSCSI, mptsas y MegaRAID en x86-64. La de SD se confirmó una vez forzando la espera, porque la tarjeta emulada contesta al instante. La entrega a IDE, a las tarjetas de red y a xHCI no la comprueba ninguna prueba: solo que siguen funcionando. El kernel sigue siendo de un solo hilo. No se ha probado en hardware real.

Etapa 5: con IOMMU (VT-d en x86-64, SMMUv3 en ARM64, la de RISC-V), cada controlador cargable solo alcanza por DMA los marcos que él mismo pide; el primer marco le quita todo lo demás. Los integrados en el kernel y los dispositivos sin controlador siguen viendo toda la RAM, y no hay reasignación de interrupciones. Probado en QEMU con `cargo xtask disks`: cada disco cargable se repite confinado, sin accesos rechazados (virtio-scsi solo en ARM64 y RISC-V, y sin `iommu_platform`, así que no pasa por la IOMMU). QEMU 11.1 exige en RISC-V el bit U en las entradas intermedias de la tabla, que la especificación reserva: se pone, y en hardware estricto podría fallar. La SMMU y la IOMMU de RISC-V solo cubren el bus 0. No hay AMD-Vi ni se ha probado en hardware real.

Etapa 6, **escrita y no validada** (ningún equipo la ha ejecutado): si la base de un controlador I2C la rellena el firmware en `_CRS`, se sigue esa copia sin ejecutar AML (la forma del firmware de referencia de Intel); el táctil y el teclado I2C-HID hacen el reinicio que pide la norma y prueban más registros de descriptor; los acelerómetros Kionix dan una lectura al arrancar (`NANO i2c.acceleration`); y si ningún bus o dispositivo responde, el arranque lo dice. Probado solo contra un controlador simulado. Quedan fuera: un intérprete AML completo (interrupciones, energía por dispositivo y otras formas de calcular la base), la batería AXP288 (comparte bus con el procesador y equivocarse puede colgar el equipo), el sonido con Intel SST (firmware firmado del fabricante) y SDIO (nada lo usa hasta que haya Wi-Fi sobre ese bus).

## 5. Para probar en hardware real

Lo que se elija a partir de la etapa 6 depende del equipo. Desde Linux, en el portátil de pruebas:

```
lspci -nn
lsusb
ls /sys/bus/sdio/devices /sys/bus/i2c/devices /sys/bus/acpi/devices
```


lspci -nn
