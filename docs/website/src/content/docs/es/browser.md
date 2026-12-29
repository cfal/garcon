---
title: "Pestañas del navegador"
description: "Previsualiza una aplicación en su ejecutor, toma el control de una pestaña compartida del navegador y devuélvesela a un agente."
---

Ejecuta tu servidor de desarrollo en un [terminal](/es/terminals/). Elige **Nueva pestaña del navegador** en el mismo ejecutor e introduce la URL de la aplicación, por ejemplo `http://localhost:5173`. Una pestaña remota llega directamente al localhost de ese equipo.

Si el navegador no está disponible, comprueba la conexión del ejecutor e instala Chromium o Chrome en ese host. Puedes definir `GARCON_BROWSER_EXECUTABLE` con la ruta del ejecutable. Los ejecutores de Linux y macOS admiten pestañas.

## Previsualizar un cambio remoto desde tu teléfono {#preview-a-remote-change-from-your-phone}

Para la navegación de agentes, el sitio debe permitir el acceso de agentes. En las [reglas de CLI](/es/executors/connect/#cli-grants) del worker, basta con elegir **Personalizado**, permitir **Iniciar y reanudar chats** y seleccionar el ámbito **Solo este ejecutor**. Esto también permite a la cuenta del worker iniciar y reanudar chats.

1. [Conecta un worker de Linux o macOS](/es/executors/connect/#verify-the-connection) con Chromium o Chrome instalado. Abre un terminal en ese worker en el directorio del proyecto e inicia el servidor de desarrollo. Mantenlo en ejecución y anota el puerto.
2. En un chat de ese worker, pide a un agente con acceso al shell que use `garcon-cli browser open http://localhost:5173`, navegue hasta la pantalla modificada y deje la pestaña abierta bajo el control del agente. Sustituye el puerto de tu servidor. El worker llega a su propia dirección de loopback, así que puedes mantener el servidor vinculado a localhost.
3. En tu teléfono, abre el mismo espacio de trabajo de Garcon. En **Configuración > Aplicación > Apariencia > Barra de navegación móvil**, activa **Navegador**. Toca **Navegador** en la barra inferior y selecciona la pestaña del agente bajo **Pestañas del navegador abiertas**. Comprueba la etiqueta del ejecutor.
4. Toca **Tomar el control**. Prueba la interacción modificada, como filtrar una lista y borrar el filtro. Cuando termines, toca **Dejar que el agente continúe**. En pantallas estrechas, abre **Acciones de la vista** para encontrarlo.

Para previsualizar manualmente con el acceso de CLI desactivado, toca **Navegador > Nueva pestaña del navegador**, selecciona el worker si se te pide e introduce la URL de localhost.

## Compartir el control {#share-control}

Abre una pestaña de un agente para observarla. Elige **Tomar el control** para interactuar tú mismo con la página y luego **Dejar que el agente continúe** al terminar. Un agente no puede quitarte el control.

Cada ejecutor admite ocho pestañas. Todos en el espacio de trabajo comparten sus pestañas y su perfil temporal del navegador, incluidas las sesiones iniciadas. Cerrar una pestaña no borra las cookies. El navegador se detiene 60 segundos después de cerrarse la última pestaña. Usa una cuenta de pruebas y cierra sesión al terminar.

## Controlar una pestaña desde la CLI {#drive-a-tab-from-the-cli}

Sustituye `TAB_ID` por el ID que devuelve open y `e12` por una referencia de la instantánea actual.

```sh
garcon-cli browser open http://localhost:5173 --json
garcon-cli browser snapshot TAB_ID
garcon-cli browser click TAB_ID e12
garcon-cli browser release TAB_ID
```

Después de navegar, toma una instantánea nueva antes de elegir otro elemento. Usa `garcon-cli browser tabs` para comprobar quién tiene el control y los cuadros de diálogo abiertos. Repite `--executor <uuid>` en cada comando cuando te dirijas a otro equipo.

Incluso una persona que ejecuta la CLI usa las reglas de **Acceso de los agentes al navegador** en Configuración. Los valores predeterminados permiten el acceso a sitios y las descargas y deniegan las subidas. Revisa las excepciones de sitio antes de entregar una pestaña con sesión iniciada. Estas reglas rigen las acciones de la CLI, no tu interacción directa con la pestaña.
