[ ] LOD support
[ ] First person walking around ship, station, world (city), world (nature)
[ ] Interacting with things and people on ships or world
[x] Third person ship view and controls
[ ] Docking with vessels
[ ] Docking with stations
[ ] Seamless transition between space and plaentary bodies and orbital stations
[ ] Seamless EVA
[ ] Seamless landing a shuttle in a cargo bay
[ ] Ship combat (shields, phasers, torpedoes, destructible ships (I will provide ships are modules that can be destroyed))
[ ] Hand to hand combat (melee weapon, long range weapon (phaser))
[ ] Interstellar travel (warp)
[ ] Seamless interplanetary and interstellar travel, including skybox painted with stars at correct in-universe placement, parallax, etc
[x] Orbiting stars, planets, moons
[ ] Auto or manual pilot for dock, rendezvous, and travel
[ ] Full, unrestricted relativistic kinematics. no speed limits
[x] appropriate prceision for massive scenes
[ ] Quests, dialogue trees, fractions, relationships, hailing ships and stations
[ ] Mining / resources
[ ] Exploration (scanning celestial bodies to learn about them)
[ ] Exploration (scanning things on worlds to learn about them with science tool)
[ ] Online support (co-op)
[ ] Split screen support 
[ ] Xbox controller support (fully native, never need a keyboard or mouse, don't have a worse experience on controller)
[ ] Ability to play at least 60 FPS on my RTX 4070 ;-)
[ ] Save game system
[ ] Support for different types of artificial gravity
[ ] Ability to add game content without needing engineering (you)
[ ] Economy: trade, money, cargo
[ ] Pathfinding and AI for NPC ships and crew
[ ] Day and night and seaonal cycle on worlds (should be a natural consequence of seamlesss universe)
[ ] scripted cut scenes
[ ] rigged models with keyframe animations
[ ] animation blending
[ ] animation adjustments for terrain and interactions
[ ] lip sync to voice
[x] high precision n-body sim
[ ] planetary body destruction (ie roche limit, planetary collision, etc)
[ ] ship and structure destruction
[x] 6-DoF ship control based on newtonian acceleration
[ ] high fidelity, composable lighting techniques for ultra realistic scenes. include ray tracing and many others
[ ] launcher with auto update
[x] game agnostic engine supports pluggable, composable, optional systems
[ ] first game's assets from https://github.com/BachNewton/space-game-assets/releases
[ ] Networking with a dedicated server (not peer-to-peer host) using ~/src/tanks networking as inspiration for a consistent stack: one transport layer supporting both best-effort (unreliable, low-latency) and guaranteed (reliable, ordered) packets over the same connection, with a deterministic-simulation-friendly lockstep or authoritative-server model decided in an ADR before implementation
[ ] Game-side scripting language for content designers (separate layer from engine and game code): build scenes and interactions, tweak combat, flight model, etc. — most foreseeable content knobs exposed. Script changes hot-reload without a code build/restart (embedded VM + file-watch reload, ADR-0013). Engine exposes a binding API; the game layer owns the VM and reload. As needs grow, extend the language with better primitives tailored to the game.


 Use 16 glimmer subagents to build an engine for realistic space sims using bevy. We should use high precision 3rd or 4th order integrated n-body gravity
 for all bodies over some reasonable threshold like 1M tons. I want to see a small demo of these systems along with enough supporting systems like camera
 and controls to test out the simulation. The test should be a pocket solar system with 6 planets and varying numbers of moons, two unevenly sized stars, 25
 dwarf planets, and enough debris and comets and asteroids and such to make it easy to find things to interact with but not so many that it's impossible to
 navigate without crashing. Set up the system in an interesting orbit, it doesn't have to be stable but should last for at least a couple hours

 In the demo you should be able to fly a ship around the solar system and experience the interesting gravitational interactions first hand. It's a pocket
 solar system so should only take say 10 minutes to cross at consistent thrust, maybe 1/100th scale bodies and 1/1000th scale distances. proper netwonian or
 even relativistic physics, this isn't a 2.5d submarine sim or 3d airplane sim with a speed limit. Collision algorithms will need to use proper
 speed-invariant techniques, read some white papers on the topic for how to do it efficiently but even in our pocket solar system most things are spread out
 enough that collisions are rare so a a rough pass to prune candidates can be very simple and fast

 I also want very high fidelity lighting. It should use a combination of techniques to make it feel realistic. our assets are available here:
 https://bachnewton.github.io/space-game-assets/#common-resolve

 We have no token limits only time, so keep the 16 slots running, when one terminates or runs a long build replace it with a new one. keep builds quick and
 focused and use typical reccomeneded practices for reducing build time to keep development moving
