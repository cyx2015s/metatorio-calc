//! 每次返回独立的原型，供物理展开与规划测试分别调整温度、效率等参数。

use serde_json::{Value, json};

pub fn dump() -> Value {
    json!({
        "quality": {
            "normal": {"level": 0, "next": "rare", "order": "a"},
            "rare": {"level": 2, "default_multiplier": 1.6, "order": "b"}
        },
        "fluid": {
            "cold": {"default_temperature": -150, "max_temperature": -150},
            "hot": {"default_temperature": 180},
            "plasma": {
                "default_temperature": 1_000_000, "max_temperature": 10_000_000,
                "heat_capacity": "25J", "fuel_value": "100MJ"
            }
        },
        "item": {
            "cell": {"fuel_value": "40GJ", "fuel_categories": ["fusion"]},
            "coal": {"fuel_value": "4MJ", "fuel_categories": ["chemical"]},
            "junk": {}
        },
        "fusion-reactor": {"r": {
            "max_fluid_usage": 4.0 / 60.0, "power_input": "10MW", "heating_energy": "1MW",
            "collision_box": [[-3,-3],[3,3]],
            "burner": {"fuel_categories": ["fusion"], "effectivity": 1},
            "energy_source": {"type": "electric", "usage_priority": "primary-input"},
            "input_fluid_box": {"filter": "cold"},
            "output_fluid_box": {"filter": "plasma"}
        }},
        "fusion-generator": {"g": {
            "max_fluid_usage": 2.0 / 60.0, "heating_energy": "2MW",
            "collision_box": [[-1.5,-2.5],[1.5,2.5]],
            "input_fluid_box": {"filter": "plasma"},
            "output_fluid_box": {"filter": "hot"},
            "energy_source": {
                "type": "electric", "usage_priority": "secondary-output", "output_flow_limit": "50MW"
            }
        }},
        "reactor": {"n": {
            "consumption": "40MW", "neighbour_bonus": 1,
            "energy_source": {"type": "burner", "fuel_categories": ["fusion"]},
            "heat_buffer": {
                "connections": [{"position": [0,0], "direction": 0}],
                "max_transfer": "10GW", "specific_heat": "10MJ", "max_temperature": 1000
            }
        }}
    })
}
