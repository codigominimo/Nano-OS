# Nano Security — propuesta

[English](SECURITY.md)

**Estado: las fases 0 a 5 están hechas en x86-64; el resto es propuesta.** Una protección solo pasa a "hecha" cuando tiene una prueba que se puede repetir.

El análisis se hizo leyendo el código de x86-64 y `nano-kernel`. ARM64 y RISC-V no se han revisado a fondo, y las carencias no se han intentado explotar.

## Lo que ya existe (no se reimplementa)

| Mecanismo | Alcance |
|---|---|
| Procesos en modo usuario con espacio de direcciones propio | un fallo termina el proceso, no el sistema |
| Código sin escritura y datos sin ejecución; guardas de pila | kernel y programas |
| Permisos `files.read`, `files.write`, `display` | solo aplicaciones |
| Aplicaciones sin red ni órdenes; no escriben en `EFI`, `/N/etc` ni `/N/nano` | solo aplicaciones |
| Firma Ed25519 de controladores, módulos y catálogo; rechazo de versiones anteriores | al descargar, instalar y cargar |
| SHA-256 de cada parte de un paquete `.nano` | detecta daños, no autoría |
| TLS 1.3 con clave del servidor fijada | descargas |
| IOMMU | controladores cargables, donde la máquina la tiene |
| Usuarios, contraseñas con sal y 100 000 vueltas, permisos de archivos | consola |
| Registro del kernel en memoria (`dmesg`) | se pierde al apagar |

## Carencias y contradicciones

Por gravedad, tal como estaban antes de la fase 0 (la 1 está resuelta en x86-64 y la 2 donde hay fuente de azar):

1. **Los servicios no tienen control de permisos.** Las restricciones son solo para aplicaciones. Un servicio puede abrir la pantalla y entonces ejecutar cualquier orden de consola (`DISPLAY_OPEN` y `COMMAND`), mandar mensajes a cualquier proceso o quedarse la red. `httpd` procesa datos de la red.
2. **Números de secuencia TCP predecibles** (`0x4E410000 + n << 16`): permite suplantar conexiones.
3. **No hay modelo de capacidades para procesos.** Las `Capability` de `module.rs` son dependencias entre módulos, no control de acceso.
4. **Fuerza bruta sin freno:** `login` y `su` admiten intentos sin límite ni espera. Sin usuarios creados, `user` es administrador sin contraseña.
5. **La red atiende una conexión cada vez:** un cliente lento la ocupa hasta 5 s y puede repetirlo.
6. **Aplicaciones sin firma:** se ejecuta cualquiera que esté en el disco.
7. **No hay raíz de confianza:** sin Secure Boot nadie verifica el cargador ni el kernel; quien escriba en el disco puede cambiar `passwd`, permisos, `PROFILES` o el sistema. Ninguna comprobación hecha por software lo evita.
8. **Sin SMEP, SMAP ni ASLR** (no aparecen en el código de x86-64).
9. **Los controladores corren con todo el privilegio.** El principio de mínimo privilegio no se cumple para ellos; la IOMMU solo limita el DMA.
10. **Documentación contradictoria:** `users.rs` dice que no hay permisos de archivos y `perms.rs` los implementa.
11. **CPU y memoria:** las aplicaciones de consola no tienen límite de CPU (a propósito) y pueden pedir toda la memoria.
12. **El perfil Gaming no está definido.**

Hoy la entrada está prácticamente cerrada (solo ARP y TCP 80) y las aplicaciones no tienen red: un firewall por proceso tendrá poco que controlar hasta que existan sockets.

## Arquitectura

Tres capas, en un solo sentido:

```text
respuesta   security-ips
                |
análisis    security-ids   security-monitor
                |                |
detección   security-core: eventos, política, capacidades  (kernel)
            audit, firewall, dos, bruteforce, integrity
```

- El **mecanismo** va donde está lo que protege: la pila de red y el acceso están en el kernel, así que su filtro y sus límites también.
- Un **módulo** es, según el caso, una política activable (firewall, dos, bruteforce) o un servicio en modo usuario (monitor, ids, ips).
- El kernel emite eventos y nunca depende de las capas superiores: no hay ciclos.

| Componente | Dónde | Depende de | Hace |
|---|---|---|---|
| security-core | kernel | — | eventos, política, comprobación de capacidades |
| security-audit | kernel | core | cola en memoria y registro en disco encadenado |
| security-firewall | kernel | core, audit | entrada denegada salvo lo declarado; salida por proceso |
| security-bruteforce | kernel | core, audit | espera creciente y bloqueo temporal |
| security-dos | kernel | firewall | ritmo, conexiones simultáneas, cuotas de CPU y RAM |
| security-integrity | kernel | core, audit | firmas y resúmenes de archivos y módulos |
| security-monitor | servicio | audit | estado y alertas |
| security-ids | servicio | monitor | patrones anómalos; solo lee |
| security-ips | servicio | ids | respuestas temporales |
| security-web | servicio | firewall, ids | reglas HTTP; cuando haya un servidor que proteger |
| security-vault | servicio | core, integrity | secretos cifrados |

## Interfaces

```rust
pub struct Event { pub at_ms: u64, pub kind: Kind, pub severity: Severity,
                   pub pid: u32, pub source: [u8; 16], pub value: u64 }

pub enum Verdict { Allow, Deny }

// kernel: punto único de decisión
pub fn check(subject: Pid, action: Action) -> Verdict;
pub fn emit(event: Event);              // nunca bloquea

// respuestas que puede pedir el IPS; todas caducan
pub enum Response { BlockSource { ip: [u8; 4], seconds: u32 },
                    Throttle { pid: u32, percent: u8, seconds: u32 },
                    Stop { pid: u32 } }
```

- **Fase 0:** las capacidades de los servicios (red, pantalla, órdenes, modelo y a quién escriben) van en una tabla del kernel, `nano-kernel/src/security.rs`. Lo que sigue es el objetivo.
- **Capacidades:** `net.listen:<puerto>`, `net.connect`, `ipc:<servicio>`, `display`, `console.command`, `security.read`, `security.respond`. Las declara el manifiesto **firmado**; lo no declarado se deniega.
- **Llamadas nuevas:** `SEC_EVENT` (leer, con `security.read`) y `SEC_RESPOND` (con `security.respond`).
- **Política:** `/N/etc/security`, texto `clave = valor`, solo lo escribe un administrador.

## Fallo seguro

- Política ilegible: se conserva la última válida y, sin ella, la de fábrica.
- IDS o IPS caídos: el firewall sigue y los bloqueos caducan solos.
- Registro lleno o disco con errores: se cuentan los eventos perdidos; ningún servicio se detiene.
- Nunca se bloquean solos la consola local, el puerto serie ni la puerta de enlace.
- No se impone ningún límite a las aplicaciones por defecto: las cuotas se activan por política.

**Registros:** cada entrada lleva el resumen de la anterior. Esto detecta cambios y huecos, pero no que alguien con acceso al disco reescriba toda la cadena; para eso hace falta anclar el último resumen fuera (servidor remoto) o en un TPM.

## Macromódulos

| Perfil | Incluye | Opcional |
|---|---|---|
| Base | core, audit, integrity | — |
| Core | Base, firewall, bruteforce | monitor |
| Desktop | Core, monitor | vault |
| Server | Core, dos, monitor | ids, ips, web, vault |
| Gaming | Core (se define cuando exista el perfil) | — |
| IA | Core, dos (cuotas) | vault |

## Presupuesto de recursos

Objetivos a comprobar, no medidas:

| Componente | RAM máxima | CPU |
|---|---|---|
| core + audit | 64 KiB | ninguna en reposo |
| firewall + dos + bruteforce | 32 KiB | una pasada por hasta 32 reglas por paquete |
| integrity | 16 KiB | solo al cargar o bajo petición |
| monitor | 128 KiB | menos del 1 % en reposo |
| ids + ips | 512 KiB | menos del 2 % en reposo |

Las tablas de orígenes son de tamaño fijo y descartan la entrada más antigua. Sin dependencias nuevas: `sha2` y `ed25519-dalek` ya están.

## Plan por fases

Primero x86-64; ARM64 y RISC-V deben seguir compilando y quedan pendientes. La lógica va en `nano-kernel` para compartirla.

| Fase | Contenido | Criterio de aceptación |
|---|---|---|
| 0 ✅ x86-64 | Capacidades para servicios; secuencia TCP aleatoria | en QEMU, un servicio sin permiso recibe `Denied` y la red sigue respondiendo; en el host, las secuencias no siguen un patrón |
| 1 ✅ x86-64 | security-core y audit; orden `ausearch` | cada denegación y contraseña fallida deja un evento; una avalancha no agota memoria |
| 2 ✅ x86-64 | firewall, bruteforce, dos | puerto sin declarar: sin respuesta; tras 5 fallos hay espera; con un cliente lento otro es atendido (en el host); el tráfico legítimo pasa (QEMU) |
| 3 ✅ x86-64 | integrity: firma de aplicaciones y registro en disco | paquete sin firma rechazado (QEMU); línea cambiada o registro borrado (QEMU), detectado |
| 4 ✅ x86-64 | monitor, cuotas y perfil Server | instalar `server` trae lo esencial y quitarlo lo retira; un proceso con cuota no la supera |
| 5 ✅ x86-64 | ids e ips | un escaneo y una fuerza bruta simulados generan alerta y bloqueo que caduca; tráfico normal, ningún bloqueo |
| 6 ✅ x86-64 | vault y web | requieren antes cifrado con clave protegida, varias conexiones TCP y un servidor web real |

La fase 3 cambia el formato de instalación de aplicaciones y necesita decidir quién firma. SMEP y SMAP pueden entrar en la fase 0 o 1.

Pendiente de la fase 0: ARM64 y RISC-V no comprueban las capacidades. Sin RDRAND ni `virtio-rng` la secuencia TCP solo varía con el reloj.

Fase 1: 256 eventos en memoria, que se pierden al apagar; lo repetido seguido se cuenta una vez. Solo un administrador los ve. En ARM64 y RISC-V solo se anotan las contraseñas y los permisos de archivos. La política configurable no está hecha.

Fase 2: la conexión lenta se corta al segundo si otra espera (a los 5 s si ya mandó su petición); 32 conexiones por origen cada 10 s; la espera de contraseñas es común a todas las cuentas, de 2 s a 5 min, y se olvida al reiniciar. Falta el control de salida por proceso (las aplicaciones no tienen red), la política configurable y las cuotas de CPU y RAM (fase 4).

Fase 3: las aplicaciones se firman con la clave que ya firma controladores y catálogo (`cargo xtask app sign`). La firma cubre el manifiesto, que lleva el resumen de cada archivo, y se comprueba al instalar y al ejecutar; los binarios sueltos de `/bin` también la necesitan. El registro está en `/0/nano/security.log` (primer volumen), se escribe antes de cada orden y cada minuto, y `ausearch -v` lo comprueba. Cada trozo de 64 KiB que se vuelve a leer mientras la aplicación corre debe coincidir con el del arranque (probado en el host). Que corten o rehagan el registro se nota por un ancla en una variable UEFI (líneas y último resumen), que se pone al día cada vez que se escribe en el disco (antes de cada orden y, sin órdenes, cada minuto); `ausearch -r` acepta el registro actual. En la sesión live el registro queda solo en memoria: no se escribe en los discos ni en el firmware. No protege de quien controle el kernel o el firmware: ningún software puede desde la misma máquina. Lo que lo acota, sin hacer, es Secure Boot con claves propias (impide cambiar el kernel), un TPM (deja constancia de lo arrancado) y enviar el registro a otra máquina (lo ya enviado no se puede borrar). Para llamar al firmware, su código de ejecución queda con escritura y ejecución a la vez, y no está probado en hardware real.

Fase 4: las cuotas solo limitan aplicaciones y no hay ninguna por defecto. Un administrador las escribe en `/0/etc/security` (primer volumen): `quota.<id>.memory = <KiB>` y `quota.<id>.cpu = <segundos>`, con `*` para todas; se leen al lanzar la aplicación. La memoria cuenta sus marcos (tablas de página aparte del primer mapeo pueden pasarse en unas pocas) y la CPU, los segundos de ejecución en modo usuario. El monitor es el servicio `secmon`, parte del perfil `server`: pasa al registro del sistema las denegaciones de servicios y aplicaciones, bloqueos de contraseña y de red, firmas no válidas, cambios y recortes, y cuotas. No guarda estado propio ni responde a nada (fases 5). En ARM64 y RISC-V no hay cuotas ni avisos.

Fase 5: el macromódulo `ids` instala `secids` y `secmon`. `secids` recibe del kernel los intentos contra puertos cerrados (`SEC_PROBE`) y, si un origen llama a 8 distintos en 10 s, pide no atenderlo 60 s (`SEC_BLOCK`, máximo 10 min). Nunca se bloquea la puerta de enlace ni este equipo; si `secids` no está, el firewall sigue igual. Detección y respuesta van en un mismo servicio. La fuerza bruta no necesita respuesta nueva: no hay acceso por red, y la de la consola ya la frena y avisa (fase 2); la consola local nunca se bloquea. No detecta escaneos lentos ni repartidos entre varios orígenes, y un origen falsificado puede hacer que se bloquee a otro equipo de la red durante un minuto. Sin ARM64 ni RISC-V.

Fase 6: la red atiende hasta 8 conexiones TCP a la vez, 4 como mucho por origen, y sigue entregando las peticiones de una en una; una conexión parada no retrasa a las demás. `httpd` sirve los archivos de `/0/www` (primer volumen), sin límite de tamaño: el kernel los lee según el cliente los recibe, respetando su ventana. Reglas web: solo `GET` y `HEAD`; rutas sin `..`, archivos ocultos, códigos `%` ni caracteres raros, y el kernel lo vuelve a comprobar (host y QEMU x86-64). Solo HTTP, sin cifrado; nombres solo ASCII; no hay control de congestión; en ARM64 y RISC-V solo salen las páginas fijas. `vault set|get|list|rm` guarda secretos por usuario en `/0/nano/<usuario>.vault`, cifrados con AES-256-GCM; la clave sale de una contraseña que se pide cada vez y no se guarda: sin ella no se recupera nada. Nombre y valor se cifran; cada intento fallido queda registrado (`vault-failed`) y frena el siguiente (host y QEMU x86-64). La clave se deriva con Argon2id (7 MiB y 5 pasadas), así que cada contraseña probada cuesta esa memoria; los almacenes creados antes (SHA-256) se siguen abriendo y se convierten la próxima vez que se usan. Límites: quien se lleve el archivo aún puede probar contraseñas, solo que más despacio, así que conviene una larga; en un equipo con muy poca memoria libre (hacen falta unos 128 MiB, porque el heap del kernel es una dieciseisava parte) el almacén no se abre; se puede borrar o restaurar una copia anterior; el kernel ve la contraseña y los secretos; la contraseña y los valores son solo ASCII; los programas no pueden leer el almacén; sin fuente física de azar (RDRAND) no se puede guardar.

Registro remoto: con `log.remote = a.b.c.d[:puerto]` en `/0/etc/security` (puerto 514 si no se dice), cada línea que se guarda en el registro se envía además a esa máquina como datagrama syslog, con su resumen encadenado, así que lo enviado no se puede borrar desde aquí (host y QEMU x86-64). Límites: UDP sin confirmación, cifrado ni autenticación, así que por el camino se pueden perder, leer o falsificar líneas; un hueco solo lo nota quien revise la cadena; las líneas salen antes de cada orden y al menos cada minuto, no al instante; no se envía nada desde una sesión live, sin volumen del sistema o sin red.

**Pruebas:** cada fase tiene pruebas en el host (política, filtro, contadores, cadena, con entradas malformadas) y casos en QEMU que intentan el ataque y comprueban también que lo legítimo sigue funcionando.

## Fuera del alcance

Detección de malware por firmas, cifrado de disco, Secure Boot propio y protección contra quien tenga acceso físico.
