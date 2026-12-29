# Arquitectura

[English](ARCHITECTURE.md) · **Castellano**

Lo marcado como **(fase N)** es diseño, no código.

## Niveles

1. **Nano Base**: arranque, kernel, detección de hardware, gestor de módulos.
2. **Módulos de hardware**: controladores elegidos por identificadores del dispositivo.
3. **Módulos Core**: lo común para un sistema funcional.
4. **Macromódulos**: listas declarativas de capacidades (Server, Desktop, AI, Embedded). No son binarios.

## Arranque

```
UEFI → EFI/BOOT/BOOTX64.EFI → mapa de memoria → ExitBootServices
     → pila, GDT, TSS e IDT propias → asignador de marcos → tablas de páginas
     → recuperar memoria del firmware → heap → temporizador
```

## Memoria

Identidad (dirección virtual = física). Se mapea la RAM y, por debajo de 4 GiB, lo reservado; la página 0 y las guardas de las pilas quedan fuera. Los permisos salen de las secciones PE de la imagen: nada es escribible y ejecutable a la vez. La lógica (mapa de bits, heap, construcción de tablas) está en `nano-kernel` sin `unsafe` y se prueba en el host; `nano-boot` aporta el acceso a la memoria.

| Decisión | Motivo | Coste |
|---|---|---|
| Solo UEFI, sin BIOS | Sin código de 16 bits; existe en x86-64, ARM64 y RISC-V | No arranca en PC sin UEFI |
| Cargador y kernel en una sola imagen | El mismo ejecutable lee el initrd antes de salir de UEFI | Actualizar el kernel sustituye también el cargador |
| Destino `windows-msvc` con subsistema EFI | Mismo formato PE y ABI que UEFI; sin descargar destinos | Aportamos `memcpy` y afines; migrar a `x86_64-unknown-uefi` es posible |
| ISO generada por `xtask` | Sin `xorriso` ni `mtools`; salida reproducible | ~260 líneas propias; FAT12 limita el EFI a ~2 MiB |
| Sin dependencias externas, salvo la de firmas | Control del tamaño y auditoría | Definimos a mano lo que usamos de UEFI |

## Procesos

Cada proceso tiene su propia raíz de tablas: comparte las del kernel, sin permiso de usuario, y añade lo suyo a partir de `0x4000_0000_0000`. Se entra al kernel solo por la IDT (`int 0x30` para las llamadas). Hay una única pila de kernel, que no es expulsable: cambiar de proceso es sustituir el estado guardado y el CR3.

## Modelo del sistema (fases 4 y 5)

Híbrido: aplicaciones y servicios en procesos aislados; controladores en el kernel cuando esté justificado. HTTP, gráficos e inferencia quedan fuera del kernel.

Un módulo está **instalado** (en disco; solo metadatos en RAM), **cargado** (código en memoria) o **activo** (en ejecución). Descargar un controlador en caliente no se promete.

Manifiesto de módulo: identidad, versión, arquitecturas, tipo, dependencias, capacidades ofrecidas y requeridas, interfaces con versión, IDs de hardware, recursos, política de activación, resumen y firma. El resolutor es código portable sin E/S, probado en el host. Los componentes compartidos se instalan una vez y se conservan mientras algo los necesite.

## Red y macromódulos

El controlador y TCP/IP están en el kernel; los protocolos de aplicación, en procesos. El contrato es de petición y respuesta (`NET_RECEIVE`, `NET_REPLY`), no de sockets: basta para un servidor estático y habrá que ampliarlo. TCP es propio y mínimo para no añadir dependencias.

Un macromódulo es una lista declarativa de módulos (ver [instalación modular](INSTALL.es.md)). Instalar toma la unión; retirar uno recalcula la unión de los que quedan, así que lo compartido se conserva. El disco guarda la elección en `EFI/NANO/PROFILES` y el catálogo firmado en `EFI/NANO/CATALOG`.

## Escritorio

El kernel no dibuja: presta la pantalla del firmware a un proceso y le entrega eventos de teclado y ratón. Ventanas y letra están en `nano-gui`, un crate aparte para probarlo en el host. Se repinta solo el rectángulo que cambia calculando cada punto, sin copia intermedia: ahorra 4 MiB a cambio de CPU.

## IA

La inferencia ocurre en un proceso de usuario con `nano-ai`, un crate portable probado en el host. El kernel solo copia el modelo a páginas de solo lectura de ese proceso y le concede más tiempo de CPU.

## Consola, usuarios y permisos

La [consola](CONSOLE.es.md) es parte de `nano-kernel`, así que es igual en todas las plataformas, que solo ponen teclas, pantalla, reloj y tarjeta de red. Los usuarios y los permisos de archivos también son lógica del kernel: se guardan en `/N/etc` y no en el sistema de archivos, así que se comportan igual en FAT32, exFAT, ext y NTFS, y solo Nano OS los respeta.

## Controladores, interrupciones y DMA

Los controladores de disco y algunos de red son binarios firmados que se cargan al arrancar y hablan con el kernel por una interfaz versionada (`nano-driver`); corren con todo el privilegio. Esperan por interrupciones donde pueden y sondean si no. Con IOMMU, cada controlador cargable solo alcanza por DMA la memoria que pidió (ver [Nano Hardware](HARDWARE.es.md)).

## Contratos

Llamadas al sistema, IPC, dispositivos y módulos llevarán versión propia y tipos `repr(C)` o formatos serializados. No se expone la ABI de Rust. `BootInfo` es interno (se compila junto) y aun así lleva versión.

## Instalación

La ISO incluye pantalla, teclado y red. Los demás controladores, incluido el del disco, se descargan según el hardware detectado y se guardan en `EFI/NANO/DRIVERS`, que lee el firmware antes de que arranque el kernel (ver [instalación modular](INSTALL.es.md)). Un medio con `EFI/NANO/INSTALL` verifica el lote de paquetes, crea en el primer disco vacío una GPT con tres particiones: el cargador (`nano-loader`), un sistema con el kernel y los paquetes, y un hueco para el segundo sistema (ver [actualización del kernel](KERNEL-UPDATE.es.md)). Un solo paquete dudoso aborta antes de escribir.

Un paquete lleva nombre, versión, arquitectura, contenido y firma Ed25519 sobre todo ello. La clave pública se fija al compilar el kernel.

**Excepción a «sin dependencias»:** `ed25519-dalek` para verificar firmas, porque la criptografía no se escribe a mano (detalle en el [informe de la fase 6](reports/PHASE-6.es.md)).

Un medio con `EFI/NANO/SETUP` abre el instalador interactivo, que puede descargar el catálogo y los paquetes de un repositorio externo por HTTPS.

La red se configura por DHCP (`nano-kernel::netcfg`), que también resuelve el nombre del repositorio.

La descarga usa TLS 1.3 con la clave del servidor fijada al compilar (`nano-kernel::https`, con las dependencias `embedded-tls`, `p256` y `sha2`; ver [HTTPS](INSTALL.es.md#https)). La actualización con vuelta atrás está en [su documento](KERNEL-UPDATE.es.md).

## Portabilidad

`nano-kernel` no depende del firmware ni toca hardware; la lógica pura de una arquitectura va en módulos con su nombre (`paging_x86_64`). Cada plataforma aporta su crate de arranque: `nano-boot` (x86-64, UEFI) y `nano-virt` (ARM64 y RISC-V, con procesos y controladores del repositorio, pero sin IA). ARM 32 bits se evaluará aparte. ESP32 no tendrá el sistema completo: perfil reducido o terminal remoto.
