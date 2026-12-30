---
title: "Despliegue y redes"
description: "Expón Garcon de forma segura mediante HTTPS, conserva los prefijos de URL y los upgrades de WebSocket, y configura las direcciones públicas del controlador y de los workers."
---

Ejecuta un controlador en un equipo de confianza y luego expón solo los endpoints que tus navegadores y workers necesitan. Garcon es un espacio de trabajo de un solo usuario con autenticación activada por defecto.

## Acceso local y remoto {#local-and-remote-access}

El controlador predeterminado escucha en `127.0.0.1:8080`. Para un proxy en el mismo host, deja esa vinculación de loopback en su sitio. Para un contenedor o un proxy protegido separado, vincula a la interfaz accesible y restringe el acceso al backend con reglas de firewall o de red.

```sh
garcon-controller --bind-address 127.0.0.1 --port 8080 \
  --public-url https://garcon.example.com
```

Completa la configuración de la cuenta a través de loopback antes de abrir el acceso público. Luego confirma el inicio de sesión a través de la URL pública. Usa HTTPS para el acceso remoto desde el navegador. Si el servidor está expuesto a Internet, no uses la opción que desactiva la autenticación, pensada solo para entornos locales de confianza.

## Proxy inverso {#reverse-proxy}

Garcon usa HTTP normal además de upgrades de WebSocket. Un proxy completo debe reenviar `/ws` del navegador y los endpoints de los ejecutores, no solo la página de inicio. Los ejecutores remotos abren dos sockets simultáneos al mismo endpoint para el control principal y el tráfico de la conexión masiva.

Para nginx con TLS ya configurado, define el mapa de `Upgrade` en el contexto `http`:

```nginx
map $http_upgrade $connection_upgrade {
    default upgrade;
    '' close;
}
```

Dentro del `server` HTTPS, conserva las rutas y los encabezados `Upgrade`:

```nginx
client_max_body_size 50m;

location / {
    proxy_pass http://127.0.0.1:8080;
    proxy_http_version 1.1;
    proxy_set_header Host $host;
    proxy_set_header Upgrade $http_upgrade;
    proxy_set_header Connection $connection_upgrade;
    proxy_read_timeout 3600s;
}
```

Estos bloques asumen que la emisión de certificados, las redirecciones de HTTP a HTTPS y los controles de acceso se configuran por separado. Los encabezados reenviados no determinan la URL pública de Garcon; establece `--public-url` explícitamente.

Para limitar las solicitudes por dirección de cliente detrás de un único proxy nginx de confianza, añade estas directivas dentro del bloque `location` e inicia el controlador con `--trust-proxy`. Actívalo solo cuando los clientes no puedan llegar directamente al backend y el proxy sobrescriba ambos encabezados.

```nginx
proxy_set_header X-Forwarded-For $remote_addr;
proxy_set_header X-Real-IP $remote_addr;
```

El límite del cuerpo coincide con el límite predeterminado de solicitudes de 50 MiB de Garcon (`GARCON_MAX_REQUEST_BODY_SIZE=52428800`). Mantén alineado el límite del proxy si cambias ese ajuste. El límite predeterminado de 1 MiB de nginx puede rechazar archivos adjuntos y guardados de archivos con HTTP 413 antes de que Garcon los reciba; los límites individuales de archivos adjuntos siguen aplicándose.

## Prefijos de ruta {#path-prefixes}

La misma aplicación compilada puede ejecutarse en un montaje anidado sin recompilarla:

```sh
garcon-controller --base-path /tools/garcon \
  --public-url https://garcon.example.com/tools/garcon/
```

Usa `location /tools/garcon/` con `proxy_pass http://127.0.0.1:8080` y sin barra final en `proxy_pass`. Conserva el prefijo original; no lo elimines ni reescribas los cuerpos de respuesta. El montaje sin barra redirige a su forma con barra, conservando la consulta. Las solicitudes fuera del montaje configurado devuelven 404.

La ruta de la URL pública debe coincidir con la ruta base. Los encabezados de reenvío no infieren una reescritura de ruta. Ejecuta la compilación de producción a través de Garcon, no mediante un servidor estático genérico ni `vite preview`, porque Garcon inyecta el montaje en tiempo de ejecución.

Un origen está pensado para una instalación de Garcon. Los prefijos de URL no aíslan el almacenamiento del navegador. Cuando muevas una instalación a otro prefijo, cierra sus pestañas y borra el service worker antiguo y los datos del sitio. Esto elimina las preferencias y los borradores locales del navegador, no los chats del servidor.

## Redes de los workers {#worker-networking}

Las URL públicas de los ejecutores pueden usar rutas personalizadas y cadenas de consulta. Dirige ambos upgrades de WebSocket a la ruta interna adecuada. Un worker que se conecta al controlador necesita acceso a `/executor/<executor-id>` bajo el montaje configurado. Un controlador que se conecta a un worker que escucha conexiones usa el endpoint `/executor` de ese worker, o su ruta de proxy configurada. No expongas rutas del controlador no relacionadas solo para conectar un worker.

Mantén activada la verificación de certificados TLS. Para un worker detrás de un terminador TLS, usa `--no-tls` solo en su backend protegido y anuncia el endpoint externo `wss:`. El cifrado de Noise no protege el HTTP del navegador ni oculta los metadatos del transporte externo. Consulta [Conectar un equipo](/es/executors/connect/).

## Verificar un despliegue {#verify-a-deployment}

Prueba el inicio de sesión, un chat normal, un terminal interactivo y la lectura de un archivo a través de la URL pública. Conecta un worker y comprueba que la conexión principal esté lista y revisa el estado de la conexión masiva. Recarga una URL interna de la aplicación. Comprueba que las URL generadas para compartir y para la incorporación tengan el esquema, el host y el prefijo correctos antes de distribuirlas.
