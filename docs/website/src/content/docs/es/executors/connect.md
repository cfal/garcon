---
title: "Conectar un equipo"
description: "Conecta un worker de Garcon en cualquiera de las dos direcciones con TLS, credenciales privadas, comprobaciones de disponibilidad y reglas de CLI opcionales."
---

Configura ambos extremos con la misma compilación de Garcon. Las URL de conexión contienen un secreto: mantenlas fuera de commits, capturas de pantalla, transcripciones de agentes, argumentos de comandos y registros habituales.

## Elegir una dirección {#choose-a-direction}

| Conexión | Cuándo usarla |
| --- | --- |
| [Worker → controlador](#worker-connects-outward) | El worker puede llegar al controlador, pero no acepta tráfico entrante. |
| [Controlador → worker](#controller-connects-to-a-listener) | El worker tiene una dirección estable accesible desde el controlador. |

La flecha muestra qué equipo abre la conexión. Una vez conectados, el tráfico fluye en ambos sentidos.

## Preparar el controlador {#prepare-the-controller}

Para un controlador detrás de un proxy TLS, establece su URL pública explícitamente. Si está montado bajo una ruta, configura ambos valores de forma coherente:

```sh
garcon-controller \
  --base-path /garcon \
  --public-url https://controller.example.com/garcon/
```

Esto conserva la vinculación de loopback predeterminada para un proxy en el host del controlador. Para un contenedor o un host de proxy separado, vincula a una interfaz accesible y restringe el acceso directo al backend. Conserva el prefijo en el proxy, que debe admitir dos upgrades de WebSocket simultáneos al endpoint del ejecutor. Los encabezados reenviados por sí solos no configuran la dirección pública de Garcon.

## El worker se conecta hacia fuera {#worker-connects-outward}

1. Abre **Configuración > Servidor > Ejecutores** y añade un ejecutor que se conecte al controlador.
2. Guarda la URL de conexión completa generada en un archivo privado o en un secreto del servicio en el worker. La URL tiene un fragmento `#secret=...`.
3. Inicia el worker con esa credencial en su entorno, no como argumento `--connect`:

```sh
GARCON_CONTROLLER_URL="$(cat /private/controller-connection-url)" \
garcon-executor \
  --config-dir "$HOME/.garcon" \
  --project-base-dir /srv/repos
```

Para exportar la URL en el controlador sin imprimirla, ejecuta `garcon-cli executor connection <executor-id> --output ./worker-connection.txt` con el ID de ejecutor real. Transfiere el archivo nuevo de forma privada al worker. El comando se niega a sobrescribir un archivo existente.

Usa el modo `0600` y una cuenta de operador de confianza para el archivo de credenciales. Garcon consume la variable antes de iniciar los procesos hijos de proveedores y terminales, pero los procesos privilegiados y los diagnósticos del servicio aún pueden inspeccionar el entorno inicial.

## El controlador se conecta a un receptor {#controller-connects-to-a-listener}

Inicia un worker con un certificado y una clave privada legibles por su cuenta:

```sh
garcon-executor --listen 19781 --bind-address 0.0.0.0 \
  --tls-cert /private/fullchain.pem --tls-private-key /private/key.pem \
  --config-dir "$HOME/.garcon" --project-base-dir /srv/repos
```

Revela explícitamente la credencial existente del receptor:

```sh
garcon-executor connection-url \
  --config-dir "$HOME/.garcon" \
  --advertise-url wss://worker.example.com:19781/executor
```

Pega esa URL en una entrada de tipo **El controlador se conecta al ejecutor**. El comando de revelado no inicia un worker ni crea una credencial. Su salida estándar es sensible. Sustituye las direcciones de vinculación comodín por un nombre de host accesible.

Detrás de un proxy TLS protegido, sustituye las dos opciones de TLS por `--no-tls`, permite que solo el proxy acceda al puerto de escucha sin TLS y anuncia la URL externa `wss:`. No combines las opciones de TLS con `--no-tls`. La renovación del certificado requiere reiniciar el worker.

## Verificar la conexión {#verify-the-connection}

Comprueba que el ejecutor figure como “Listo” en Ejecutores. Prueba la exploración de directorios en el destino, inspecciona su catálogo de modelos y luego inicia una tarea inocua en la carpeta prevista. Las conexiones principal y masiva tienen estados independientes. Comprueba ambos si los chats funcionan pero Archivos o Git no.

Toda conexión usa cifrado obligatorio con secreto compartido de Noise, incluidas las conexiones `ws:`. TLS también protege los metadatos del transporte externo y la identidad del certificado. No actives certificados sin verificar como solución habitual para un nombre de host incorrecto o una CA ausente. Consulta [seguridad](/es/security/).

Para comprobar una aplicación en ejecución, [obtén una vista previa de un cambio remoto desde tu teléfono](/es/browser/#preview-a-remote-change-from-your-phone). Mantén el servidor de desarrollo vinculado al localhost del worker y abre la pestaña en ese worker.

## Permisos de CLI {#cli-grants}

En **Configuración > Servidor > Ejecutores**, sigue el enlace **Permisos** del worker remoto y abre **Reglas de CLI**. Déjalas en **Desactivado** a menos que los procesos que se ejecutan con la cuenta del worker necesiten emitir comandos de la CLI de Garcon. Las reglas de Script del worker se editan en la misma página y se aplican de forma independiente.

| Preajuste | Acciones |
| --- | --- |
| Desactivado | Deniega el acceso de la CLI del worker. Valor predeterminado integrado de un ejecutor nuevo, que aún puede ejecutar agentes remotos. |
| Solo lectura | Permite metadatos de chat, transcripciones, lectura de tickets y lectura de programaciones. |
| Privilegiado | Permite todas las acciones excepto **Mantenimiento del espacio de trabajo** y desactiva **Permitir la administración de ejecutores**. |
| Admin | Permite todas las acciones. |
| Personalizado | Establece cada acción en **Permitir** o **Denegar**. Editar un preajuste selecciona Personalizado. |

Cada preajuste se combina con un ámbito en **¿Dónde puede trabajar la CLI?**

| Ámbito | Acciones directas sobre un destino conocido | Listas y búsquedas de chats | Programaciones compartidas |
| --- | --- | --- | --- |
| Solo este ejecutor | Ejecutor de origen | Ejecutor de origen | Fuera del ámbito |
| Acceso directo a otros ejecutores | Cualquier ejecutor | Ejecutor de origen | Fuera del ámbito |
| Todos los ejecutores, incluida la búsqueda compartida | Cualquier ejecutor | Todos los ejecutores | Sujetas a los permisos de programación y a los relacionados |

El ejecutor que ejecuta la CLI es el origen, y estas reglas pertenecen solo a ese worker. **Solo este ejecutor** limita las operaciones de chat que se dirigen a un ejecutor a los chats del propio worker. **Acceso directo a otros ejecutores** también permite un chat o ejecutor conocido en cualquier equipo, incluido Local, mientras las listas y las búsquedas permanecen en el worker. **Todos los ejecutores, incluida la búsqueda compartida** también lista y busca entre ejecutores. Cada operación sigue necesitando su propia regla establecida en **Permitir**. Las operaciones con permiso independiente que no tienen destino de ejecutor, como leer y actualizar tickets, alcanzan los datos de todo el espacio de trabajo en todos los ámbitos. Los valores predeterminados integrados para un ejecutor nuevo son todas las acciones denegadas y el ámbito **Solo este ejecutor**. **Valores predeterminados** en los ajustes de Ejecutores establece lo que reciben los ejecutores nuevos. La CLI de Local es independiente. Usa una conexión privada al controlador y no tiene reglas de CLI.

Con **Iniciar y reanudar chats** permitido, un worker puede iniciar un turno en un chat dentro del ámbito mediante `resume-async` con el modo `manualBypass` o `bypassPermissions` guardado del chat, incluso cuando **Responder a solicitudes de permiso del proveedor** y **Controlar chats en ejecución** están denegados. Ambos comandos de reanudación también necesitan **Metadatos de chat y fragmentos** y **Leer transcripciones**. **Controlar chats en ejecución** es necesario para redirigir y leer recibos. Consulta [reanudar a través de una puerta de enlace](/es/cli/#resuming-through-an-executor-gateway).

**Permitir la administración de ejecutores** es un interruptor independiente y está desactivado por defecto. Sin él, un worker no puede revelar credenciales de conexión ni asignar proveedores. Consulta [fronteras de permisos](/es/permissions/#keep-boundaries-explicit) y [destino de la CLI](/es/cli/#runtime-and-execution-target).

## Workers en Docker {#docker-workers}

Usa el `docker-compose.executor.yml` independiente del repositorio con Compose 2.30 o posterior, un `executor.env` privado y volúmenes de worker separados. No lo combines con el archivo Compose del controlador ni compartas estado. [Workers en Docker](/es/executor-docker/) incluye recetas completas para ambas direcciones.
