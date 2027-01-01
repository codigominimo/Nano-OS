# Paquetes de aplicaciones

[English](PACKAGES.md)

Un archivo `.nano` es una aplicación: un manifiesto, un programa por arquitectura y recursos opcionales. Instalada, sigue siendo ese único archivo.

## Probarlo

```powershell
cargo xtask app pack calculator
cargo xtask app pack calculator 1.1.0
cargo xtask app put build\nano.calculator_1.0.0.nano
cargo xtask app put build\nano.calculator_1.1.0.nano
cargo xtask iso live
cargo xtask app run x86_64
```

En la terminal de Nano OS (`arm64` y `riscv64` funcionan igual):

```
nano install /0/nano.calculator_1.0.0.nano
nano list
nano run nano.calculator 2 + 3
reboot
nano run nano.calculator 6 x 7
nano install /0/nano.calculator_1.1.0.nano
nano remove nano.calculator
```

`app run` arranca QEMU con `-no-reboot`: tras `reboot`, lánzalo otra vez. El disco conserva lo instalado.

`df` enumera los volúmenes. En la sesión live de x86-64, `/0` está en memoria y el disco de aplicaciones es `/1`: ahí usa `/1/` en lugar de `/0/`.

Si la aplicación pide permisos, `nano install` los enseña y pregunta `[y/N]`; cualquier
respuesta que no sea `y` cancela. Donde no se puede preguntar (la terminal del
escritorio, o con tuberías o redirección) se niega, salvo con `nano install -y`.

## Formato

`NANOAPP1`, la longitud del manifiesto (u32, little endian), el manifiesto y después los archivos que declara, en orden:

```
id=nano.calculator
version=1.0.0
abi=3
runtime=native
requires=console
name=Nano Calculator
min_os=0.2.0
exec=x86_64 <bytes> <sha256>
exec=arm64 <bytes> <sha256>
res=help.txt <bytes> <sha256>
```

El instalador rechaza: un archivo que no es un paquete, cortado o con bytes de más; un identificador o versión no válidos; un nombre de recurso que se sale del paquete; un resumen que no coincide; otra ABI; un runtime distinto de `native`; un módulo que el sistema no ofrece (hoy `console` y `files`); un permiso desconocido; un `min_os` más nuevo que el sistema; y un paquete sin programa para esta máquina.

Son opcionales `name`, `description`, `author`, `type`, `min_os` y `permissions` (`files.read` y `files.write`). El paquete se genera con `nano package` ([SDK](SDK.es.md)).

Una aplicación Java declarará `runtime=java…`. Todavía no hay JVM, así que se rechaza.

## Dónde va cada cosa

| Ruta en el volumen | Contenido |
|---|---|
| `/N/nano/apps/<id>_<versión>.nano` | La aplicación. Es su propio registro: el instalador no escribe ni borra nada más de ella |
| `/N/home/<usuario>/.local/share/<id>/` | Datos personales de quien la instaló. `nano remove` los conserva |

Los paquetes se leen, comprueban y copian en trozos de 1 MiB; nada del paquete tiene que quedarse en memoria, y el programa se [carga según se ejecuta](APPS.es.md). Una copia interrumpida no aparece en la lista y el siguiente `nano install` la sustituye, así que una instalación o actualización que falla deja entera la versión anterior o la nueva. Si se va la luz entre el archivo nuevo y el borrado del antiguo, quedan los dos y se usa el más nuevo. Tras un corte puede quedar algo de espacio ocupado.

No se instala una versión anterior sobre una más nueva: quítala antes. Nunca se sobrescribe un archivo con el mismo nombre que no sea de la aplicación.

## Usuarios

Las aplicaciones se ejecutan como quien esté dentro, con sus [permisos de archivos](CONSOLE.es.md#permisos). `/N/nano/apps` es de `root`, así que solo un administrador las instala y quita. La carpeta de datos se crea para quien instala; los demás usuarios aún no tienen una.

## Catálogo

`cargo xtask app index` genera `build\catalog\`, un catálogo de prueba local con la forma que tendrá `nanoos-packages`:

```
nano-index=1
sequence=1

id=nano.calculator
version=1.0.0
arch=x86_64 arm64 riscv64
abi=3
runtime=native
requires=console
file=packages/nano.calculator_1.0.0.nano
size=45508
sha256=…
```

Es un archivo de texto estático, con un bloque por versión. `nano update`, `search`, `install <id>` y `upgrade` todavía no existen; descargarán el paquete y usarán el mismo instalador local.

### Confianza (diseñada, sin implementar)

Los resúmenes de paquetes e índice solo detectan daños. Antes de instalar nada remoto:

1. El kernel lleva una **clave raíz** (Ed25519). Su parte privada se guarda sin conexión.
2. `keys`, en el catálogo, lista las claves de quienes publican y su validez, firmada con la raíz.
3. `index.sig` firma el índice entero con una de esas claves. Sin firma válida, el índice se ignora.
4. `sequence` solo crece: se rechaza un índice anterior al último aceptado.
5. Un paquete descargado debe coincidir en tamaño y resumen con el índice firmado.
6. Una clave se revoca publicando una lista `keys` nueva; cambiar la clave raíz exige una versión nueva del sistema.

Nada de este diseño de catálogo existe todavía. Lo que sí hay: en x86-64, una aplicación solo se instala y ejecuta si está [firmada](SECURITY.es.md). En ARM64 y RISC-V, instalar un archivo local es confiar en quien lo copió.

## Todavía no

- Catálogo remoto y dependencias entre aplicaciones; firmas en ARM64 y RISC-V.
- Las aplicaciones leen, escriben y borran archivos, pero no leen los recursos de su paquete.
