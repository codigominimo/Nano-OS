# Actualización con vuelta atrás

[English](KERNEL-UPDATE.md) · **Castellano**

Alcance: x86-64. `actualizar` trae controladores, módulos y kernel, los escribe en el sistema libre y vuelve atrás si falla.

## Idea

El disco guarda **dos sistemas completos**. Se actualiza siempre el que no está en uso, y el cambio solo queda fijo cuando el nuevo arranca bien. Van completos (kernel, controladores, módulos y catálogo) porque un kernel antiguo no tiene por qué entender módulos nuevos.

| Partición | Contenido | Quién escribe |
|---|---|---|
| ESP, 1 MiB | cargador mínimo y `STATE` | el cargador y la confirmación |
| sistema A | volumen como el de hoy | la actualización, si B está en uso |
| sistema B | igual | la actualización, si A está en uso |

El **cargador** es una aplicación UEFI propia y pequeña, como `nano-efi`. No se actualiza nunca: lee `STATE`, elige sistema y arranca su `BOOTX64.EFI` por la ruta de su partición, para que el kernel encuentre sus ficheros igual que ahora.

`STATE` es un sector: sistema fijo, candidato (o ninguno), si el candidato ya se probó y una suma de comprobación.

## Secuencia

1. `actualizar` escribe el sistema libre entero y lo relee.
2. Escribe en `STATE` «candidato = B, sin probar».
3. El cargador marca «probado» **antes** de arrancar B.
4. B carga controladores, comprueba que puede escribir en su disco y escribe «fijo = B».
5. Si B no llega al paso 4, el siguiente arranque vuelve a A.

## Fallos

| Fallo | Resultado |
|---|---|
| Corte escribiendo el sistema libre | arranca el fijo |
| Corte escribiendo `STATE` | un sector: queda el valor anterior; si la suma no cuadra, arranca A |
| El candidato entra en pánico | reinicia solo y vuelve al fijo |
| El candidato se cuelga | **hay que reiniciar a mano**; después vuelve al fijo |
| El candidato arranca pero un programa falla | **no vuelve atrás**: la confirmación solo cubre el arranque |
| Fallo en el cargador | el disco no arranca; por eso es mínimo y no se actualiza |

## Cambios que hizo falta

- Cargador nuevo (`crates/nano-loader`).
- Instalación con tres particiones; antes era una.
- El kernel del repositorio, como paquete firmado con versión y la misma regla contra versiones anteriores.
- Confirmación al arrancar y reinicio ante pánico.
- Pruebas en QEMU: actualización correcta, candidato que entra en pánico, candidato que se cuelga y corte a media escritura.

## Límites

- Los discos ya instalados **hay que reinstalarlos**: cambia el particionado.
- No protege de un disco defectuoso ni del cargador.
- El firmware solo se ha probado en QEMU (OVMF). Arrancar desde una segunda partición puede comportarse distinto en un PC real.
- Sin Secure Boot, el cargador no verifica firmas; se verifican al descargar.

## Fases

1. **Hecha:** cargador (`crates/nano-loader`) y disco de tres particiones.
2. **Hecha:** `actualizar` al sistema libre, con prueba única, confirmación, reinicio ante pánico y vuelta atrás. Probado en QEMU: actualización correcta, pánico y prueba sin confirmar. El corte a media escritura no tiene prueba propia.
3. **Hecha:** el repositorio publica `kernel.npk`, firmado y con versión; se rechazan las anteriores. Si sus ABI no son las del medio de instalación, falla con `NewerMedium`: hay que generar un medio nuevo. En discos sin cargador el kernel no cambia.

La confirmación ocurre tras cargar los controladores y pedir la red, antes de los programas. Los discos instalados con el cargador de la fase 1 se actualizan sin prueba, como antes.
