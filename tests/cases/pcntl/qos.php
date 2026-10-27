<?php
// Darwin QoS classes are exposed as the Pcntl\QosClass enum
var_dump(enum_exists('Pcntl\QosClass'));
var_dump(pcntl_getqos_class());
var_dump(pcntl_getqos_class() === Pcntl\QosClass::UserInteractive);
var_dump(Pcntl\QosClass::cases());
var_dump(pcntl_setqos_class(Pcntl\QosClass::Background));
var_dump(pcntl_getqos_class());
var_dump(pcntl_setqos_class(Pcntl\QosClass::UserInitiated));
var_dump(pcntl_getqos_class());

// the stub makes the argument required even though the C parser accepts zero
foreach ((new ReflectionEnum('Pcntl\QosClass'))->getCases() as $c) {
    echo $c->getName(), "\n";
}
try { pcntl_setqos_class(); } catch (ArgumentCountError $e) { echo $e->getMessage(), "\n"; }
try { pcntl_setqos_class(Pcntl\QosClass::Default, 1); } catch (ArgumentCountError $e) { echo $e->getMessage(), "\n"; }
try { pcntl_setqos_class("nope"); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
var_dump(pcntl_getqos_class());
