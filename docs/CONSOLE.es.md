# Consola

[English](CONSOLE.md)

La consola vive en el kernel, así que funciona aunque fallen los programas. Se comporta como una terminal de Linux, con mucho menos dentro.

## Nano Console

El prompt es `usuario@nanoos:~$ `: usuario en verde, carpeta en azul y `~` para la carpeta propia. Los mensajes llevan `[ OK ]`, `[INFO]`, `[WARN]` o `[ERROR]`. Los colores son secuencias ANSI, así que el puerto serie y la pantalla ensean lo mismo; `dmesg` guarda texto sin ellas. La paleta está en `crates/nano-abi/src/style.rs`. En x86-64 la pantalla oculta las líneas técnicas `NANO ...` del arranque (los fallos salen como error); el puerto serie y `dmesg` las conservan todas.

## Edición de la línea

| Tecla | Hace |
|---|---|
| Izquierda, Derecha, Inicio, Fin | Moverse por la línea |
| Retroceso, Supr | Borrar |
| Arriba, Abajo | Línea anterior y siguiente del historial (100 líneas) |
| Tab | Completa una orden o una ruta; si hay varias, las enseña |
| Ctrl+C | Descarta la línea, o detiene una aplicación que espera entrada |
| Ctrl+U | Vacía la línea |
| Ctrl+L | Limpia la pantalla |

A una aplicación que calcula sin parar la detiene el límite de tiempo de CPU.

## Órdenes

`help` las enumera y `help <orden>` enseña cómo se usa.

| Área | Órdenes |
|---|---|
| Archivos | `edit`, `ls [-l] [-a]`, `cd`, `pwd`, `cat`, `cp [-r]`, `mv`, `rm [-r] [-f]`, `mkdir [-p]`, `rmdir`, `touch`, `df`, `lsblk` |
| Texto | `echo`, `head [-n N]`, `tail [-n N]`, `grep [-i] [-v] [-n] [-c]`, `wc [-l] [-w] [-c]`, `less` |
| Comparar y empaquetar | `sort [-r] [-n] [-u] [-f]`, `uniq [-c] [-d] [-u] [-i]`, `diff [-u] [-q]`, `tar -c\|-x\|-t [-v] -f archivo [-C carpeta]` |
| Ayuda | `help`, `man <orden>` |
| Inspección | `find [-name]`, `du [-s]`, `stat`, `hexdump`, `sha256sum` |
| Hardware y registro | `lshw`, `lspci`, `lsusb`, `lsmod`, `rmmod` (solo administradores), `dmesg`, `ausearch` (eventos de [seguridad](SECURITY.es.md), solo administradores), `date`, `uptime` |
| Usuarios | `whoami`, `id`, `adduser [--admin]`, `chmod`, `chown`, `deluser`, `passwd`, `su`, `logout` |
| Red | `ip`, `ping [-c N]`, `nslookup`, `wget [-O archivo]` |
| Servicios | `systemctl [status|start|stop|restart nombre]`, `kill <pid>` (solo administradores, salvo consultar) |
| Sistema | `loadkeys [es|us]`, `sh`, `free`, `ps`, `uname`, `setup-nano` (solo en la sesión live), `reboot`, `poweroff`, `exit`, `clear`, `history`, `help` |
| Aplicaciones | `nano install`, `list`, `run`, `remove` |

## Editor

`edit archivo` abre el archivo, o lo empieza si no existe.

| Tecla | Hace |
|---|---|
| Flechas, Inicio, Fin | Moverse |
| Retroceso, Supr | Borrar |
| Ctrl+O | Guardar |
| Ctrl+X | Salir; si hay cambios, pregunta |
| Ctrl+K | Cortar la línea (seguidas se juntan) |
| Ctrl+U | Pegar lo cortado |

Usa 80x24. Escribe en UTF-8 (lo que no lo sea se ve como `?` y se conserva), no busca texto ni deshace, y abre hasta 512 KiB.

## Tuberías y redirección

```
cat notas | grep -i nano | wc -l > cuenta
echo "otra línea" >> notas
```

Funcionan entre las órdenes de archivos y de texto, no con `ps`, `free` ni con las aplicaciones.

## Varias órdenes, variables y scripts

```
mkdir /0/copia && cp *.txt /0/copia || echo "no se pudo"
nombre=informe; echo $nombre $USER > /0/$nombre
sh copia.sh hoy
```

| Se escribe | Hace |
|---|---|
| `a; b` | Ejecuta `a` y luego `b` |
| `a && b`, `a \|\| b` | `b` solo si `a` fue bien, o solo si falló |
| `*`, `?` | Los archivos que encajan, en orden; los ocultos, solo si se pide el punto. Sin ninguno, se queda como está |
| `NOMBRE=valor`, `$NOMBRE` | Variables; además `$USER`, `$HOME`, `$PWD` y `$?` (0 si la anterior fue bien) |
| `sh archivo [argumentos]` | Ejecuta sus líneas, con `$1`, `$2`… y `$#` |
| `# …` | Comentario |

Las comillas simples lo dejan todo tal cual; las dobles, solo sustituyen variables. Ctrl+C detiene lo que quede cuando mata una aplicación o se pulsa en una pregunta. Una línea o un script ejecutan como mucho 10 000 órdenes.

## Servicios

Los servicios son los programas que arrancan con el sistema (`httpd`, `logger`…). `systemctl` los enumera con su estado, `ps` enseña su número, y `systemctl stop`, `start` y `restart` (o `kill`) los paran y vuelven a abrir; al reiniciar el equipo vuelven todos. `systemctl status` deja `True` en 3 si está parado. Solo en x86-64.

## Teclado

`loadkeys es` o `loadkeys us` cambia la distribución al momento y la guarda en `/0/etc/keyboard`; `loadkeys` sola dice cuál está puesta. La pantalla dibuja las letras del español; los demás signos que no sean ASCII salen como `?`. Los nombres con ñ o tildes no caben en FAT32.

## Diferencias con Linux

- `/` contiene los volúmenes: `/0`, `/1`… `df` los enumera.
- `tar` no comprime (no hay `-z`) y guarda nombres y contenido, no dueños, modos ni fechas; los archivos son ustar, que Linux lee. `sort` ordena por bytes y no tiene `-k`. Las páginas de `man` son cortas y no se pasan por páginas.
- `grep` busca texto tal cual, no expresiones regulares.
- El shell no tiene `if`, `for`, funciones, `$(…)`, `export` ni `~`; `sh` no se puede redirigir.
- `date` enseña el reloj de la placa como UTC y `uptime` cuánto llevan en marcha los programas. `dmesg` guarda los últimos 64 KiB.
- `lshw` enumera cada dispositivo PCI con el controlador que se lo quedó, o `-` si ninguno; `lshw -v` añade dónde están sus registros. También lista los dispositivos USB, I2C y SPI, sin decir quién los lleva. Ver [Nano Hardware](HARDWARE.es.md).
- `lspci` y `lsusb` enseñan números, no nombres: lo que había al arrancar o se ha conectado después.
- Las órdenes de red ocupan la máquina hasta que acaban; Ctrl+C las corta (en ARM64 y RISC-V, no). No hay trabajos en segundo plano (`&`). `wget` solo habla HTTP sin cifrar y deja el archivo en la carpeta actual (`-O -` lo enseña).
- `less` solo avanza: espacio para seguir, `q` para salir.

## Usuarios

Al principio solo está `user`, administrador y sin contraseña. `adduser ana` crea un usuario normal con su carpeta `/N/home/ana` y pide una contraseña, que puede quedar vacía. Solo los administradores añaden, borran o cambian a otros. `su` cambia de usuario (a un administrador no le pide contraseña) y `exit` vuelve. En cuanto alguien tiene contraseña, el sistema pregunta `login:` al arrancar.

Se guardan en `/N/etc/passwd` del primer volumen, que en un sistema instalado es la partición de datos (ver [instalación](INSTALL.es.md#partición-de-datos)); de las contraseñas se guarda un resumen con sal.

## Permisos

Cada archivo tiene dueño y modo (`ls -l`). Las carpetas personales son de su usuario y privadas (700); todo lo demás es de `root` y lo lee cualquiera (755 las carpetas, 644 los archivos). Un administrador puede con todo. `chmod 600 archivo`, `chmod u+x,o-r archivo` (el dueño o un administrador) y `chown ana archivo` (administradores) lo cambian; `-R` alcanza lo que contiene una carpeta. No hay grupos: la cifra del medio se guarda pero no se usa.

El sistema anota los cambios en `/N/etc/permissions`, así que valen en cualquier sistema de archivos, pero solo dentro de Nano OS: el disco leído en otra máquina lo enseña todo. La terminal del escritorio aún no pide identificarse y actúa como `user`.

## Verificación

`cargo xtask console` instala un sistema y teclea estas órdenes en x86-64, ARM64 y RISC-V a la vez. La edición, las órdenes de archivos, texto, sistema (`lshw` incluida) y red, y los usuarios y permisos han pasado en las tres. No todas las órdenes están en esa prueba: `lsusb`, `dmesg`, `less`, `tail`, `deluser`, `passwd`, `chown` y `nslookup`, entre otras, solo tienen pruebas en el anfitrión o ninguna.
