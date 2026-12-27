# Consola

[English](CONSOLE.md)

La consola vive en el kernel, así que funciona aunque fallen los programas. Se comporta como una terminal de Linux, con mucho menos dentro.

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
| Archivos | `ls [-l] [-a]`, `cd`, `pwd`, `cat`, `cp [-r]`, `mv`, `rm [-r] [-f]`, `mkdir [-p]`, `rmdir`, `touch`, `df`, `lsblk` |
| Texto | `echo`, `head [-n N]`, `tail [-n N]`, `grep [-i] [-v] [-n] [-c]`, `wc [-l] [-w] [-c]`, `less` |
| Sistema | `free`, `ps`, `uname`, `reboot`, `poweroff`, `exit`, `clear`, `history`, `help` |
| Aplicaciones | `nano install`, `list`, `run`, `remove` |

## Tuberías y redirección

```
cat notas | grep -i nano | wc -l > cuenta
echo "otra línea" >> notas
```

Funcionan entre las órdenes de archivos y de texto, no con `ps`, `free` ni con las aplicaciones.

## Diferencias con Linux

- `/` contiene los volúmenes: `/0`, `/1`… `df` los enumera.
- `grep` busca texto tal cual, no expresiones regulares.
- No hay comodines (`*`), variables ni scripts.
- `mkdir`, `rmdir`, `rm -r` y `cp -r` a carpetas nuevas solo funcionan en FAT32.
- `less` solo avanza: espacio para seguir, `q` para salir.
