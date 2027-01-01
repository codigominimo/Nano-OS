# Hoja de ruta

[English](ROADMAP.md) · **Castellano**

## Camino a la 1.0

Los hitos van en orden y sin fechas. Cada uno se cierra solo cuando cumple su criterio.

| Hito | Objetivo | Qué incluye | Se da por hecho cuando |
|---|---|---|---|
| **0.3** | Consola funcional | editor de texto; shell con comodines, `;`, `&&`, variables y scripts; `ñ` y acentos; control de procesos y servicios; órdenes habituales; instalación en un PC real con claves propias | instalado en un portátil se edita un archivo, se escribe un script y se deja un servicio en marcha sin salir de Nano OS |
| **0.4** | Servidor utilizable por cable | HTTPS en el servidor web, SSH, renovación de DHCP, control de congestión | se administra a distancia y funciona 7 días seguidos sin reiniciar |
| **0.5** | Arranque de confianza | Secure Boot con claves propias, TPM, ancla del registro probada en hardware | un kernel modificado no arranca en un equipo real |
| **0.6** | Aplicaciones de terceros | catálogo remoto firmado, dependencias entre paquetes, recursos del paquete, red y azar para las aplicaciones, IPC | alguien escribe una aplicación con el SDK, la publica y otro equipo la instala |
| **0.7** | Escritorio | ventanas, inicio de sesión, portátiles (etapa 6), sonido, Wi-Fi (etapa 7) | se usa en un portátil sin cable ni consola serie |
| **1.0** | Estable en x86-64 | ABI y formatos de disco congelados, actualizaciones compatibles, documentación completa | actualizar desde la 0.3 no pierde datos |
| **1.x** | ARM64 y RISC-V a la par | Nano Security, pantalla y teclado para aplicaciones, prueba en una placa real | las tres arquitecturas pasan la misma batería |

- **Servidor antes que escritorio:** necesita muchos menos controladores.
- **x86-64 hasta la 1.0:** ARM64 y RISC-V siguen compilando y se completan después.
- **Fuera de la 1.0:** más IA, el perfil `gaming` y 32 bits.
- Si Wi-Fi bloquea la 0.7, pasa a un hito propio.

## Fases

Cada fase entrega código, pruebas, regresión de las anteriores e informe en `reports/`.

| Fase | Entrega | Aceptación |
|---|---|---|
| 1 ✅ | ISO UEFI, serie, excepciones, mapa de memoria | `cargo xtask test` |
| 2 ✅ | Tablas de páginas propias, asignador con liberación, heap, pila de doble fallo, temporizador | Recupera memoria del firmware; un desbordamiento de pila se informa sin reinicio |
| 3 ✅ | ACPI y PCI: inventario de hardware | El inventario coincide con los dispositivos configurados en QEMU |
| 4 ✅ | Manifiestos, resolutor y gestor con módulos enlazados estáticamente; primer controlador (virtio-rng) | Se carga solo si el dispositivo existe; conflictos y ciclos rechazados |
| 5 ✅ | Core: procesos, llamadas al sistema, IPC, initrd | Dos procesos aislados se comunican; un fallo no tumba el kernel |
| 6 ✅ | virtio-blk, instalador, paquetes locales firmados | Instala en disco vacío y arranca sin la ISO; paquete alterado rechazado |
| 7 ✅ | virtio-net y primer macromódulo demostrable: Server (HTTP estático) | Petición desde el host; desinstalar conserva lo compartido |
| 8 ✅ | Desktop por software (framebuffer) | Ventana y entrada en QEMU |
| 9 ✅ | AI: GGUF e inferencia con un modelo pequeño | Presupuesto de memoria medido, sin prometer modelos concretos |
| 10 ✅ | ARM64 y RISC-V | La misma batería básica en ambos |

Pendiente de la instalación, sin fase asignada: dependencias entre paquetes.

Los módulos cargables en tiempo de ejecución se deciden tras la fase 5, con datos de coste.

## Después de las fases

| Entrega | Estado |
|---|---|
| SDK de aplicaciones y paquetes `.nano` | hecho; firmas de aplicaciones en x86-64 (pendientes en ARM64 y RISC-V); falta el catálogo remoto de aplicaciones |
| [Consola](CONSOLE.es.md): edición de línea, órdenes de archivos y texto, tuberías, órdenes de hardware y de red | hecho; `cargo xtask console` pasa en x86-64, ARM64 y RISC-V |
| Usuarios y permisos de archivos | hecho; verificado en QEMU en x86-64, ARM64 y RISC-V |
| Leer, escribir, borrar y crear archivos desde las aplicaciones (ABI 3) | hecho; verificado en QEMU en las tres |
| Partición de datos en lo instalado, exFAT (por defecto), FAT32, NTFS o ext4; el instalador puede borrar un disco usado | hecho; verificado en QEMU en las tres |
| Sin topes fijos de imagen, pantalla y pila de los programas | hecho; verificado en QEMU en las tres |
| Lectura de archivos por trozos desde las aplicaciones (FAT32, exFAT, NTFS, ext4) | hecho; verificado en host y QEMU |
| Añadir y copiar archivos por trozos, en los cuatro formatos | hecho; verificado en host y QEMU |
| Instalar y ejecutar paquetes sin cargarlos enteros | hecho; verificado en host y QEMU |
| Programas cargados página a página; no tienen que caber en memoria | hecho; descarte verificado en host, carga en QEMU |
| Memoria dinámica para las aplicaciones (ABI 4) | hecho; verificado en host y QEMU en las tres |
| Sin límite de CPU para las aplicaciones de consola; `Ctrl+C` las para | hecho; verificado en host y QEMU en las tres |
| Pantalla, teclado, ratón y reloj para las aplicaciones (ABI 5) | hecho en x86-64; pendiente en ARM64 y RISC-V |
| [Nano Security](SECURITY.es.md), fases 0 a 6: capacidades, auditoría, cortafuegos, aplicaciones firmadas, cuotas, bloqueo de intrusos, servidor web y almacén de secretos | hecho en x86-64, verificado en host y QEMU; ARM64 y RISC-V solo en parte |

Lo pendiente está repartido en los hitos de [Camino a la 1.0](#camino-a-la-10).

El subsistema de controladores tiene su inventario y sus etapas en [Nano Hardware](HARDWARE.es.md):

| Etapa | Estado |
|---|---|
| 1 a 3: registro, ABI de controlador, red y USB portables | hechas, probadas en QEMU |
| 4: interrupciones | hecha, probada en QEMU |
| 5: IOMMU | hecha, probada en QEMU |
| 6: portátiles y tablets | escrita en parte, **no validada** en ningún equipo |
| 7: Wi-Fi | pendiente |
