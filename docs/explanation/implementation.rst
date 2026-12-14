Implementation notes
====================

Class layout
------------

Lifecycle planning and execution are coordinated by a Rust engine. The public
:class:`LifecycleManager <craft_parts.lifecycle_manager.LifecycleManager>` and
:class:`Executor <craft_parts.executor.executor.Executor>` APIs delegate lifecycle
decisions to this engine, while plugins and source handlers remain Python services
provided through the execution backend.

.. image:: /common/craft-parts/images/class_diagram.png
