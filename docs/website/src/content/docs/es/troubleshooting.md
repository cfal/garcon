---
title: "Solución de problemas"
description: "Diagnostica ejecutores no disponibles, modelos ausentes, colas atascadas, problemas de autenticación y resultados inciertos sin duplicar trabajo."
---

Empieza por el ejecutor seleccionado, no solo por el navegador. La mayoría de las operaciones tienen tanto un contexto de controlador como de equipo de ejecución. Anota la revisión de Garcon, el equipo de destino, la operación y el error saneado antes de cambiar la configuración.

## Local no está disponible {#local-is-unavailable}

Comprueba si se usó `--without-local-executor` o si `GARCON_LOCAL_EXECUTOR` está desactivada. Si el inicio informa de un ejecutor ausente, restaura el `garcon-executor` correspondiente junto al controlador o indica su ruta absoluta con `--executor-binary`. El controlador no busca Local en `PATH`.

## Un ejecutor no está disponible {#an-executor-is-unavailable}

Confirma que el proceso worker está en ejecución y coincide con la revisión del controlador. Comprueba la dirección de conexión configurada, la URL accesible, el certificado TLS y el secreto compartido privado. La URL que contiene el secreto no debe pegarse en registros públicos ni en informes de problemas.

Para un worker que inicia la conexión, `GARCON_CONTROLLER_URL` debe contener el descriptor de conexión completo. El argumento antiguo `--connect` se rechaza. Para un receptor, configura ambos archivos TLS, o `--no-tls` explícito solo en un backend protegido. Los archivos de certificado renovados requieren un reinicio.

Establece `EXECUTOR_ID` en el UUID del worker y ejecuta una comprobación de disponibilidad acotada:

```sh
garcon-cli --runtime controller executor wait "$EXECUTOR_ID" --ready --timeout 60
```

Un ejecutor sin conexión nunca recurre a Local. No cambies el destino solo para ocultar un fallo de conexión si el trabajo debe ejecutarse en el equipo original.

## Los chats funcionan, pero Archivos o Git no {#chats-work-but-files-or-git-do-not}

Inspecciona el estado de la conexión masiva por separado del enlace principal. Los proxies deben admitir dos upgrades de WebSocket simultáneos al endpoint configurado. Las operaciones que dependen de la conexión masiva esperan dentro de su plazo y fallan de forma visible; no se redirigen a Local ni al canal principal.

Comprueba también el directorio del proyecto, la propiedad, la disponibilidad de herramientas y las credenciales en el ejecutor. Una ruta del host fuera de un montaje del contenedor no está disponible dentro de ese contenedor.

## Falta un modelo o un proveedor {#a-model-or-provider-is-missing}

Comprueba la instalación de la CLI y el inicio de sesión nativo del equipo seleccionado. **Otros agentes** muestra el estado y los comandos de inicio de sesión, no un interruptor de activación. Para perfiles personalizados, verifica la asignación explícita de ejecutor, el protocolo del endpoint y la lista de modelos guardada. La detección y las pruebas necesitan un ejecutor listo; editar la configuración sin conexión no valida la conectividad por sí solo.

`localhost` significa el equipo que hace la solicitud. En Docker, significa el contenedor, no el host. Un endpoint de Ollama accesible desde un navegador puede seguir siendo inaccesible desde el ejecutor. Consulta [Modelos locales](/es/local-models/).

## Una cola dejó de avanzar {#a-queue-stopped-advancing}

Inspecciona el motivo de pausa de la cola, la aprobación pendiente o la pregunta estructurada, si el ejecutor está listo y el resultado del último turno. La pausa manual, el fallo de un turno y la incertidumbre de finalización son condiciones diferentes. Corrige la causa, revisa los prompts en cola y reanuda deliberadamente. No omitas una decisión de seguridad solo para que la cola avance.

## Un flujo de trabajo no se inicia {#a-workflow-will-not-start}

Comprueba que el ejecutor seleccionado esté listo y que la carpeta del proyecto exista allí. Elige **Guardar y ejecutar** para iniciar un borrador desde una revisión guardada nueva.

## Se rechaza una solicitud de Script {#a-script-request-is-refused}

Abre **Configuración > Servidor > Ejecutores**, elige **Permisos** del ejecutor y comprueba la regla de esa operación. Una fila de Script denegada en el chat enlaza con esos permisos. **Denegar** es definitivo. **Preguntar** espera a que una persona responda en el chat, y un turno desatendido no puede hacerlo. Una solicitud que nombra un chat o un ejecutor en otro equipo necesita un ámbito más amplio en **¿Dónde puede trabajar Script?** Un comando heredado usa la misma regla que su función de Script.

## Un resultado es desconocido {#a-result-is-unknown}

Una conexión o respuesta perdida puede ocurrir después de que la operación se completara correctamente. Inspecciona el estado actual del chat, la transcripción, el estado de Git o la configuración del ejecutor antes de repetir una mutación. Conserva los identificadores exactos de turno para las esperas de la CLI. El reinicio del worker, el vencimiento del periodo de gracia de reconexión y el reinicio del controlador no garantizan la recuperación de la ejecución activa.

Usa la recarga nativa solo para las integraciones que la exponen, y entiende que puede reemplazar el historial mostrado en lugar de reproducir cada fila exclusiva de Garcon.

## Reparación de la autenticación {#authentication-repair}

Los cambios de credenciales revocan los tokens de navegador anteriores. Inicia sesión de nuevo en los demás dispositivos. Si la durabilidad del almacenamiento es incierta o los archivos de autenticación están dañados, inspecciona el estado y los permisos del sistema de archivos, resuelve el problema de almacenamiento y reinicia; no desactives la autenticación para eludir el bloqueo de acceso causado por el fallo.

Cerrar sesión no detiene el trabajo. Una solicitud de red de cierre de sesión fallida puede eliminar el acceso local sin confirmar la revocación en el servidor. Cierra las pestañas y borra los datos del navegador en un equipo compartido; consulta [Seguridad](/es/security/).

## Un guardado entra en conflicto {#a-save-conflicts}

Otro editor, agente o terminal puede haber cambiado el archivo desde que se abrió. Lee la revisión actual, compárala con tu borrador y concilia los cambios deliberadamente. No asumas que reintentar implica que sobrescribir sea seguro. La recuperación del navegador puede conservar borradores, pero guarda el trabajo importante antes de borrar el almacenamiento local.

## Preguntas frecuentes {#common-questions}

**¿Garcon sincroniza repositorios entre equipos?** No. Clónalos, móntalos o sincronízalos tú mismo. Rutas idénticas en dos ejecutores son identidades de sistema de archivos separadas.

**¿Puedo seguir trabajando con un worker sin conexión?** El contenido guardado del espacio de trabajo sigue visible, pero para iniciar una ejecución nueva, el ejecutor debe estar listo. Parte del trabajo nativo continúa durante una desconexión temporal; eso no es un flujo de trabajo totalmente sin conexión ni una cola de trabajos persistente.

**¿Varias personas pueden compartir una instancia?** El modelo de cuenta actual es de un solo usuario. No trates las credenciales compartidas como cuentas aisladas ni los permisos de ejecutor como controles de acceso por persona.

**¿Mover un chat mueve sus archivos?** No. El traspaso explícito cambia el contexto de ejecución; prepara primero el directorio de destino y la cadena de herramientas.
