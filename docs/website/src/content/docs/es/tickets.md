---
title: "Tickets"
description: "Realiza un seguimiento del trabajo duradero con propiedades de ticket, comentarios, dependencias e historial, y luego conecta los tickets a chats de agentes."
---

Los tickets son registros duraderos de trabajo del espacio de trabajo. Créalos antes de elegir un agente, conserva su historial después de eliminar un chat y úsalos para coordinar trabajo que sobrevive a una conversación.

## Crear y organizar {#create-and-organize}

Abre **Tickets** desde el menú para añadir vistas de una ventana. Alterna entre lista y tablero, y filtra por proyecto, estado, prioridad, etiqueta, responsable o disponibilidad. El panel de detalles mantiene juntos las propiedades, los comentarios, las relaciones y la actividad.

Los estados son Abierto, En curso, En revisión y Cerrado. Al cerrar se pide Completado o Cancelado. Las prioridades van de Urgente a Alta, Normal y Baja. Mover en el tablero cambia únicamente el estado, no la asignación; los menús de estado permiten cambiar el estado con el teclado sin arrastrar el ticket.

El proyecto es una etiqueta editable de agrupación, no una frontera del sistema de archivos. El valor sugerido procede del checkout principal o de la carpeta del ejecutor propietario. Los nombres coincidentes agrupan intencionalmente el trabajo entre equipos; usa etiquetas distintas cuando los repositorios con el mismo nombre no estén relacionados.

## Iniciar un chat desde un ticket {#start-a-chat-from-a-ticket}

**Nuevo chat desde ticket** abre el cuadro de diálogo normal de Nuevo chat con un prompt editable. **Crear y abrir chat** guarda primero el ticket nuevo y luego abre ese cuadro de diálogo. Elige el ejecutor, el directorio o worktree, el agente, el modelo, los permisos, los prompts y los scripts antes de iniciar.

Abrir o iniciar un chat no asigna el ticket ni cambia su estado. Cancelar Nuevo chat deja el ticket sin cambios. Con [Garcon Script](/es/garcon-script/), un asistente puede llamar a `tickets.read(ticket_id)` y pasar la revisión devuelta a `tickets.claim(ticket_id, expected_revision)`. La lectura y la escritura tienen reglas separadas. Si la revisión cambió, vuelve a leer antes de decidir si reclamarlo.

Configura el prompt en **Configuración > Servidor > Automatización > Prompt del chat del ticket**. Las variables compatibles son `{{ticket_id}}`, `{{ticket_title}}`, `{{ticket_project}}` y `{{ticket_description}}`. Solo el ID es obligatorio. Una plantilla vacía restaura el valor predeterminado; el contenido del ticket no se expande de forma recursiva.

## Propiedad y dependencias {#ownership-and-dependencies}

Reclamar asigna el chat solicitante y lleva el trabajo en Abierto a En curso. Liberar quita esa asignación. Una reclamación registra responsabilidad; no es un bloqueo de exclusión mutua contra otros cambios.

Usa una relación de bloqueo cuando un ticket deba terminar antes de que otro esté listo. Los enlaces de relación no son dirigidos; la agrupación por ticket principal por sí sola no bloquea el trabajo. Listo significa Abierto, sin asignar y sin bloquear. Los bloqueadores cancelados siguen sin resolverse, por lo que revisa las dependencias posteriores al cancelar.

## Comentarios, historial y recuperación {#comments-history-and-recovery}

La actividad registra los cambios con su autor. Quitar un comentario conserva su texto anterior en el historial; no suprime el texto ya registrado. **Abrir origen** navega hasta el resultado del comando de origen cuando está disponible, o hasta el chat con un aviso cuando falta la fila exacta.

La recuperación de borradores es almacenamiento de pestaña del navegador, no una copia de seguridad. Después de un guardado incierto, usa **Reintentar la misma solicitud** para confirmar la operación original; no crees una mutación nueva a ciegas. Los conflictos conservan tu texto para revisarlo frente a los valores actuales.

Los tickets se guardan en `tickets.sqlite` del espacio de trabajo del controlador. Haz una copia de seguridad de una base de datos en vivo con la API de respaldo de SQLite o con `VACUUM INTO`, no copiando únicamente el archivo principal durante las escrituras en WAL. Consulta las [indicaciones de copia de seguridad](/es/backups/).
