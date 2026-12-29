---
title: "Historial, exportación y uso compartido"
description: "Vuelve a cargar el historial nativo, borra los mensajes mostrados, exporta transcripciones privadas y gestiona instantáneas públicas revocables para compartir en Garcon."
---

La transcripción visible de Garcon, el historial nativo del agente y una instantánea exportada o compartida son registros distintos. Trata cada uno según sus reglas de conservación y divulgación.

## Volver a cargar el historial nativo {#reload-native-history}

La recarga manual importa el historial nativo disponible para la sesión actual. Es útil tras una incertidumbre o una reconexión, pero no recrea todas las filas de presentación exclusivas de Garcon ni el contexto de bifurcación heredado. La disponibilidad nativa depende de la integración y del equipo de ejecución.

No uses la recarga como sustituto de comprobar si se ejecutó una mutación. Inspecciona el sistema de archivos, el estado de Git o el servicio externo según corresponda antes de reintentar una solicitud perdida.

## Borrar el historial mostrado {#clear-displayed-history}

Solo en los chats de Shell y Notes, la acción `/clear` independiente y en minúsculas requiere confirmación y un chat inactivo sin entrada pendiente. Borra la vista actual del registro de transcripciones. **Borrar mensajes anteriores**, también limitado a Shell y Notes, conserva el mensaje de usuario guardado seleccionado y todo lo posterior.

Las filas borradas desaparecen de las búsquedas futuras, de las exportaciones y del contexto de traspaso derivado del registro de transcripciones. Los enlaces compartidos existentes, las bifurcaciones, las exportaciones descargadas y los efectos de los comandos permanecen. Borrar el historial no revierte los comandos ejecutados ni garantiza un borrado seguro.

Los chats de agentes de IA no admiten estas acciones de borrado. Usa la recarga desde el historial nativo para inspeccionar el historial disponible, o [bifurca o haz un traspaso](/es/executors/handoffs/) para continuar en otro chat donde se admita.

## Exportar en privado {#export-privately}

Exporta en Markdown para lectura o en XML para el intercambio estructurado de contexto. La exportación por CLI lee el registro de transcripciones conservado actual y admite exclusiones para categorías como el contenido de herramientas:

```sh
garcon-cli --runtime controller export <chat-id>
garcon-cli --runtime controller export <chat-id> --help
```

Revisa el contenido exportado antes de adjuntarlo en otro lugar. La salida de herramientas, los prompts y el contexto de archivos explícito pueden contener credenciales o código propietario. Una exportación privada no publica por sí sola una URL compartida.

## Compartir una instantánea {#share-a-snapshot}

Compartir crea o actualiza una instantánea persistida, no una vista en vivo del chat. Abrir el cuadro de diálogo de compartir puede crear o actualizar esa instantánea. Revisa el contenido y la audiencia antes de copiar su enlace. Revoca el enlace compartido cuando ya no se pretenda dar acceso.

Cualquiera que tenga la URL pública puede leer la instantánea compartida sin tu acceso autenticado al espacio de trabajo. Actualizar o eliminar una transcripción local no retira las copias ya descargadas o compartidas en otro lugar. Configura correctamente la URL pública del controlador detrás de un proxy inverso.

## Archivar o eliminar {#archive-or-delete}

Archivar mantiene una conversación disponible para recuperarla más tarde. Eliminar es distinto y quita los datos del chat conservados en el espacio de trabajo. El historial de los tickets persiste de forma independiente; eliminar un chat de origen quita la posibilidad de abrir ese chat desde una entrada de actividad del ticket, no el ticket en sí.
