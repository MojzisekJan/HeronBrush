extends SceneTree
## Run headless after importing the project. Changing a weapon must release the old model.

func _initialize() -> void:
	run.call_deferred()

func run() -> void:
	var main := (load("res://scenes/play.tscn") as PackedScene).instantiate()
	root.add_child(main)
	var player = main.get_node("Player")
	player.set_process(false)
	await create_timer(0.2).timeout
	var old_models := []
	for i in range(10):
		old_models.append(weakref(player.container.get_child(0)))
		player.change_weapon()
	await process_frame
	await process_frame
	var retained := 0
	for model in old_models:
		if model.get_ref() != null:
			retained += 1
	var current: int = player.container.get_child_count()
	player.damage(player.health)
	var respawned: bool = player.health == 100
	print("Previous models still alive: %d / %d, current: %d, respawned at zero: %s" %
		[retained, old_models.size(), current, respawned])
	for stream in main.find_children("*", "AudioStreamPlayer3D", true, false):
		stream.stop()
	var audio = root.get_node_or_null("Audio")
	if audio:
		audio.queue.clear()
		for stream in audio.get_children():
			stream.stop()
	main.queue_free()
	for i in range(8):
		await process_frame
	quit(0 if retained == 0 and current == 1 and respawned else 1)
