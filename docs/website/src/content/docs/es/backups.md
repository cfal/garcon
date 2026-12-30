---
title: "Almacenamiento, copias de seguridad y actualizaciones"
description: "Haz copias de seguridad de los datos del controlador, los tickets y el estado nativo de los agentes, protege las credenciales privadas y actualiza todos los componentes de Garcon a la vez con la misma compilación."
---

Haz copias de seguridad por separado de los datos del controlador, los repositorios de los proyectos y el estado nativo de los ejecutores. Una copia de seguridad del controlador no contiene todos los checkouts remotos ni el historial nativo de todos los agentes.

## Propiedad del almacenamiento {#storage-ownership}

| Ubicación | Propietario y finalidad |
| --- | --- |
| `~/.garcon`, o `--config-dir` | Configuración del controlador, credenciales, espacios de trabajo y detección en tiempo de ejecución |
| Espacio de trabajo seleccionado del controlador | Metadatos de chat, registros, tickets, programaciones, [flujos de trabajo](/es/workflows/) guardados y sus diarios de ejecución |
| `<config-dir>/executor` | Estado del worker, datos de integraciones y credencial del receptor |
| Directorios nativos de agentes | Inicio de sesión e historial de sesiones nativas específicos del proveedor en cada ejecutor |
| Directorios de proyectos | Repositorios y archivos de trabajo en el equipo que los posee |
| Almacenamiento del navegador | Distribución, preferencias, contenido en caché y borradores locales del editor y del editor de mensajes |

`--workspace` y `--workspace-dir` seleccionan el almacenamiento del controlador. No trasladan el estado de los ejecutores ni cambian la detección de la raíz de configuración de la CLI. Dos controladores no pueden compartir el almacenamiento de un rol de controlador; los workers independientes necesitan raíces separadas.

## Hacer una copia de seguridad {#take-a-backup}

Para la copia de seguridad coherente más sencilla, detén los nuevos envíos, deja que el trabajo activo termine, detén el controlador y los workers correspondientes y luego copia su estado privado y sus datos de proyecto. Conserva la propiedad de los archivos y restringe el acceso: el estado de autenticación, los secretos de los ejecutores, las claves de proveedores y los inicios de sesión nativos son sensibles.

Los tickets se guardan en una base de datos SQLite independiente. Los flujos de trabajo usan `workflows.sqlite` y un `workflow-runs/<id>/journal.sqlite` por cada ejecución. No copies solo el archivo de una base de datos activa ignorando su WAL. Usa la API de copia de seguridad en línea de SQLite o `VACUUM INTO` para una copia en caliente, o detén el proceso propietario antes de copiar su estado completo. Los índices derivados de búsqueda en transcripciones se pueden reconstruir, pero eso no hace que los datos de tickets ni las transcripciones confirmadas se puedan descartar.

Los borradores locales del navegador no sustituyen a guardar un archivo ni a una copia de seguridad del servidor. Guarda las ediciones importantes antes de borrar los datos del sitio o cerrar sesión. Las instantáneas públicas de transcripciones y las exportaciones descargadas son copias adicionales que debes tener en cuenta.

## Volúmenes de Docker {#docker-volumes}

El archivo Compose del controlador persiste en volúmenes con nombre los datos de Garcon, la configuración de agentes, las skills, los historiales de Claude, Codex, Cursor, Factory y Pi, los datos y el estado XDG de OpenCode, el estado del dispositivo de Amp y la configuración de SSH. Incluye el volumen `gemini-home` de Google Antigravity, montado en `/home/garcon/.gemini`. El Compose del worker usa volúmenes separados, incluido `executor-gemini-home` para esa misma ruta.

Haz una copia de seguridad del perfil de Vercel fx en `/home/garcon/.fx` de cada contenedor. El controlador usa `fx-home` para su ejecutor Local. El worker independiente usa `executor-fx-home`. Estos volúmenes contienen sesiones nativas y pueden incluir credenciales.

Usa un proyecto de Compose distinto para cada worker. Mantén separados los volúmenes del controlador y de los workers. `docker compose down` conserva los volúmenes con nombre; `docker compose down -v` los elimina de forma permanente.

Haz una copia de seguridad del montaje de proyectos por separado. Cambiar una imagen no instala las herramientas de lenguaje del host en el contenedor; guarda las instrucciones de compilación de la imagen derivada junto a tu configuración de despliegue.

## Actualizar conjuntamente {#upgrade-together}

Lee los cambios relevantes, haz una copia de seguridad y deja que el trabajo activo termine antes de actualizar. Los controladores, los workers, la CLI y los recursos del navegador deben coincidir en el protocolo actual. Que las cadenas de versión del paquete coincidan no basta; usa la misma revisión del código fuente o una etiqueta de imagen `sha-<full commit SHA>`.

Para los paquetes instalados, vuelve a ejecutar el [instalador estable o Canary](/es/installation/#updates) en cada equipo y reinicia. Conserva una copia del paquete exacto si necesitas reproducir un despliegue de Canary.

Para un checkout del código fuente, actualiza a la revisión elegida, repite la [compilación desde el código fuente](/es/installation/#source-installation) y reinicia. Para una etiqueta mutable de Docker:

```sh
docker compose pull garcon
docker compose up --no-build -d
```

Descarga y recrea cada worker con sus propios archivos Compose y la imagen correspondiente. Vuelve a abrir el navegador para cargar los recursos actuales. Confirma el inicio de sesión, que los ejecutores estén listos, los catálogos de modelos, el acceso a archivos y un chat inocuo antes de reanudar la automatización.

## Restaurar y verificar {#restore-and-verify}

Restaura en procesos detenidos con el UID/GID esperado y permisos privados. Mantén las identidades del controlador y de los workers coherentes con las referencias de chat guardadas. Restaura los datos nativos de los agentes en su ejecutor propietario, no en el controlador solo porque coordine ese chat.

Una copia de seguridad antigua de autenticación puede reactivar inicios de sesión antiguos; revoca o rota las credenciales según corresponda. La ejecución activa y las respuestas en memoria no se reconstruyen al restaurar archivos. Inspecciona el trabajo incierto y el historial nativo antes de reintentarlo. Prueba la restauración de una copia de seguridad por separado antes de confiar en ella para la recuperación.
