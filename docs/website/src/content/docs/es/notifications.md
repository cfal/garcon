---
title: "Notificaciones"
description: "Configura las notificaciones del navegador, de sonido y de Telegram, comprende los requisitos de permisos y comprueba la entrega cuando Garcon no tiene el foco."
---

Las notificaciones te ayudan a advertir turnos completados y solicitudes que necesitan atención sin vigilar cada chat. No sustituyen revisar la transcripción conservada ni el estado actual de la cola.

## Notificaciones del navegador {#browser-notifications}

En cada navegador, abre **Configuración > Servidor > Notificaciones**, activa las notificaciones del navegador y concede permiso al sitio. La preferencia está desactivada por defecto y se aplica a ese navegador. No hay un interruptor por chat. La API de notificaciones requiere un navegador compatible y un contexto seguro, normalmente HTTPS o localhost.

Cuando Garcon no tiene el foco, envía notificaciones de finalización, aprobación y preguntas estructuradas para las conversaciones de IA. Los chats de Shell y Notes quedan excluidos. Las notificaciones de permiso se retiran cuando desaparece la solicitud correspondiente. Las políticas de notificaciones del navegador y del sistema operativo aún pueden impedir la entrega.

Si no aparece nada, comprueba que Garcon esté conectado, cambia a otra aplicación y verifica los permisos del sitio y los ajustes de foco del sistema operativo.

## Telegram {#telegram}

1. En **Notificaciones de Telegram**, introduce el token privado del bot y selecciona **Guardar token**.
2. Abre el enlace de configuración con la cuenta de Telegram prevista e inicia el bot.
3. Selecciona **Buscar mensaje del usuario** y verifica la cuenta vinculada.
4. Selecciona **Enviar prueba** y confirma la recepción. Revisa qué contenido sale de tu espacio de trabajo antes de activar el envío para proyectos sensibles.

Telegram es un servicio externo. Activarlo es independiente de elegir un modelo local y de cómo se cifra el transporte de los ejecutores.

## Preferencias de sonido e interfaz {#sound-and-interface-preferences}

Elige **Sonido al completar una tarea** en **Configuración > Aplicación > Comportamiento**. Los ajustes de tema están en **Aplicación > Apariencia**. Ambas preferencias se aplican al navegador actual. Una pestaña silenciada o la política de reproducción automática del navegador pueden afectar al sonido incluso cuando un turno haya terminado correctamente.

## Límites operativos {#operational-limits}

Las notificaciones son avisos cuya entrega no está garantizada. No sirven como comprobantes permanentes de las tareas. La falta de una notificación no demuestra un fallo, y una notificación entregada no demuestra que el código sea correcto. Usa el chat o el resultado del turno exacto de la CLI para el estado autoritativo.
