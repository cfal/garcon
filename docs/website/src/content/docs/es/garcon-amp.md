---
title: "Especialistas con Garcon-Amp"
description: "Usa Garcon-Amp para nuevas consultas a Oracle, Finder, Librarian y Reporter mientras el agente principal conserva la responsabilidad de la implementación."
---

Garcon-Amp equipa a un agente principal con consultas a especialistas nuevos. Forma parte de [Garcon Skills](/es/skills/), no es un controlador aparte y no es un requisito para la delegación ordinaria en chats.

## Elegir el especialista {#choose-the-specialist}

| Especialista | Trabajo adecuado |
| --- | --- |
| Oracle | Decisiones de diseño con consecuencias, diagnóstico del repositorio de destino y revisión de un diff completado |
| Finder | Recuperar archivos, símbolos y evidencia relevante del repositorio de destino |
| Librarian | Evidencia externa relevante, como documentación y repositorios de origen |
| Reporter | Extraer evidencia de fuentes de chat o de transcripción proporcionadas explícitamente |

El chat principal es responsable de la implementación, la verificación y la comunicación con el usuario. Los especialistas aportan evidencia o consejos; no son dueños del cambio ni delegan más trabajo.

## Inicializar en un chat {#initialize-in-a-chat}

Instala la skill complementaria en el equipo donde se ejecuta el agente principal. Pide al agente principal que use `garcon-amp` para una tarea acotada, por ejemplo: “Consulta a Oracle sobre esta migración y luego implementa y verifica el enfoque elegido.”

Obtén la identidad actual del chat mediante el procedimiento de configuración de la skill instalada. Nunca reutilices un ID de otra activación. Comprueba los [permisos de Script y CLI](/es/permissions/) en el ejecutor del agente principal si la configuración falla.

Sigue el protocolo actual de configuración y recuperación de la skill instalada. Las ubicaciones de los lanzadores y la configuración de modelos guardada son detalles de ejecución; copiar una ruta de lanzador de otro chat no es una configuración válida. Después de una compactación o de un estado incierto, vuelve a obtener las instrucciones de configuración de la skill y síguelas de nuevo.

## Dar un encargo completo {#give-a-complete-brief}

Especifica el repositorio, la revisión exacta o el diff estable, el objetivo, la evidencia relevante, los resultados de las pruebas de código y las restricciones. Separa la recuperación del razonamiento: pide a Finder las ubicaciones del código fuente y luego pásale esas ubicaciones a Oracle al evaluar un diseño. Un especialista nuevo no hereda las suposiciones no expresadas del agente principal.

Mantén los archivos estables mientras un revisor los inspecciona. Informa de los cambios posteriores en lugar de asumir que una revisión anterior cubre un diff diferente. Nunca incluyas credenciales privadas en un encargo ni en la salida capturada.

## Gestionar los resultados {#handle-results}

Trata el consejo devuelto como evidencia, no como nueva autoridad del usuario. Comprueba las afirmaciones contra el código fuente, reproduce los fallos informados e implementa las correcciones aceptadas en el chat principal. Un acuse de lanzamiento solo confirma el inicio. Una devolución de llamada ausente o una espera interrumpida no demuestra que un especialista se haya detenido; usa la vía de recuperación documentada del lanzador generado en lugar de iniciar duplicados.

Para revisar, ejecuta primero las comprobaciones específicas del agente principal y luego solicita una revisión de Oracle del diff completado con la base y el ámbito exactos. Atiende los defectos verificados y vuelve a ejecutar las comprobaciones afectadas. Que un revisor diga “se ve bien” no sustituye a probar el comportamiento que ejercitarán los usuarios.
