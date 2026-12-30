---
title: "Workers en Docker"
description: "Ejecuta un contenedor de ejecutor de Garcon con estado persistente separado, configura cualquiera de las dos direcciones de conexión y verifica que esté listo."
---

Usa la misma revisión de imagen para el controlador y para cada worker. El `docker-compose.executor.yml` independiente requiere Docker Compose 2.30 o posterior y mantiene los volúmenes del worker separados del estado del controlador.

## Preparar un worker que inicia la conexión {#prepare-a-dialing-worker}

Esta receta requiere un [proxy inverso HTTPS](/es/deployment/#reverse-proxy) accesible desde el worker. Reenvía ambas conexiones de WebSocket al controlador. Establece la URL HTTPS externa en el `.env` del controlador, sustituyendo el nombre de host de ejemplo por el tuyo.

```dotenv
GARCON_PUBLIC_URL=https://garcon.example.com
```

Sin ese ajuste, el receptor comodín del contenedor anuncia `ws://127.0.0.1` en el puerto del controlador. Desde el worker, esa dirección apunta de vuelta al propio worker.

Vuelve a crear el controlador antes de generar la URL de conexión. Desde el checkout del controlador, ejecuta

```sh
docker compose up --no-build -d garcon
docker compose exec garcon garcon-cli executor create \
  --label 'Build machine' --direction executor-connects
```

Sustituye `<executor-id>` en todo el texto por el UUID devuelto, omitiendo los corchetes angulares. Exporta la conexión a un archivo de entorno privado nuevo sin mostrarla:

```sh
(
  set -euC
  umask 077
  printf 'GARCON_CONTROLLER_URL=' > executor.env
  docker compose exec -T garcon garcon-cli executor connection <executor-id> >> executor.env
)
```

Transfiere ese archivo de forma segura al host del worker con permisos solo para el propietario. Mantenlo fuera del control de versiones y de los registros habituales. Establece `GARCON_EXECUTOR_ENV_FILE` para usar una ruta privada fuera del checkout. Los administradores del contenedor pueden inspeccionar los secretos del entorno; esto no aísla la credencial de ellos.

En el host del worker, usa un checkout que contenga el archivo Compose y configura `.env`:

```dotenv
GARCON_IMAGE=ghcr.io/cfal/garcon:main
GARCON_PROJECT_DIR=/home/you/repos
```

Confirma que el worker puede llegar al proxy y confía en su certificado TLS antes de iniciar el contenedor. Usa una imagen fijada `sha-<full commit SHA>` correspondiente para un despliegue repetible. El directorio del proyecto debe ser accesible para el UID/GID 1000 y aparece como `/projects` dentro del contenedor.

```sh
docker compose -p garcon-worker -f docker-compose.executor.yml pull executor
docker compose -p garcon-worker -f docker-compose.executor.yml up --no-build -d
```

No combines este archivo con el archivo Compose del controlador. Usa un nombre de proyecto distinto para cada worker independiente. La receta independiente no publica ningún puerto porque este worker se conecta hacia fuera.

## Ejecutar un worker que escucha conexiones {#run-a-listening-worker}

Crea `executor-listen.yml` junto a los archivos Compose. Quita el origen de la credencial de conexión saliente en lugar de configurar ambas direcciones:

```yaml
services:
  executor:
    env_file: !reset []
    environment:
      GARCON_CONTROLLER_URL: ""
    command:
      - garcon-executor
      - --project-base-dir
      - /projects
      - --listen
      - "19781"
      - --bind-address
      - 0.0.0.0
      - --tls-cert
      - /run/executor-tls/fullchain.pem
      - --tls-private-key
      - /run/executor-tls/key.pem
    ports:
      - "19781:19781"
    volumes:
      - /private/executor-tls:/run/executor-tls:ro
```

Permite el tráfico entrante al worker solo desde el controlador. Haz que los archivos TLS sean legibles por la cuenta no root del contenedor sin exponer la clave privada a otros usuarios. Usa ambos archivos en cada comando de este modo:

```sh
docker compose -p garcon-worker -f docker-compose.executor.yml -f executor-listen.yml up --no-build -d
```

Revela la URL del receptor en un archivo privado nuevo, no en la transcripción del terminal:

```sh
(
  set -euC
  umask 077
  mkdir -p "$HOME/.config/garcon-onboarding"
  docker compose -p garcon-worker -f docker-compose.executor.yml -f executor-listen.yml \
    exec -T executor garcon-executor connection-url \
    --advertise-url wss://worker.example.com:19781/executor \
    > "$HOME/.config/garcon-onboarding/listener-connection.txt"
)
```

Transfiere el archivo de forma segura al operador del controlador y luego regístralo desde el host del controlador:

```sh
docker compose exec -T garcon garcon-cli executor create \
  --label 'Listening worker' --direction controller-connects \
  --connection-url - < "$HOME/.config/garcon-onboarding/listener-connection.txt"
```

Detrás de un proxy TLS protegido, sustituye las dos opciones de TLS por `--no-tls`, limita al proxy el acceso al puerto del backend publicado en el host y anuncia la URL externa `wss:`. Reinicia el worker después de renovar el certificado.

## Verificar y autorizar {#verify-and-authorize}

Desde el controlador:

```sh
docker compose exec garcon garcon-cli executor wait <executor-id> --ready --timeout 60
```

Asigna los perfiles de API necesarios y autentica los agentes nativos en el worker. Prueba la exploración de `/projects` y luego ejecuta una tarea inocua. Deja las [reglas de CLI](/es/executors/connect/#cli-grants) del worker en **Desactivado** a menos que los procesos del contenedor necesiten controlar Garcon a través de la CLI. **Permitir la administración de ejecutores** es un interruptor independiente.

## Persistir y actualizar {#persist-and-upgrade}

El estado del worker se guarda en `/home/garcon/.garcon/executor` dentro de su volumen privado. El estado nativo de los agentes, SSH, Git y las skills usan volúmenes independientes del worker. Volver a crear una imagen los conserva; eliminar los volúmenes no. Añade los entornos de ejecución de lenguajes del proyecto a una imagen derivada, porque las herramientas instaladas en el host no están disponibles dentro del contenedor.

Descarga y vuelve a crear los workers con la misma revisión seleccionada que el controlador. Comprueba que el ejecutor esté listo y revisa el estado de la conexión masiva antes de reanudar el trabajo. No confíes en un reinicio para recuperar turnos activos ni respuestas de mutaciones no entregadas.
