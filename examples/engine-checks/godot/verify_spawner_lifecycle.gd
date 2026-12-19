extends SceneTree

func _initialize() -> void:
	run.call_deferred()

func run() -> void:
	var spawner = load("res://scripts/spawner.gd").new()
	root.add_child(spawner)
	var scene := PackedScene.new()
	var template := Node3D.new()
	scene.pack(template)
	template.free()
	spawner.scene = scene
	spawner.count = 1
	for i in range(50):
		spawner._on_triggered()
		spawner._process(0.0)
		var wave = spawner.spawned()
		if wave.size() != 1:
			quit(1)
			return
		wave[0].queue_free()
		await process_frame
	print("Live enemies: %d, tracking slots: %d" % [spawner.spawned_count(), spawner._spawned.size()])
	quit(0 if spawner.spawned_count() == 0 and spawner._spawned.is_empty() else 1)
