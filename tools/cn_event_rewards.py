"""Add verified CN event metadata to an audited CN runtime archive."""

import argparse
import csv
import json
from copy import deepcopy
from pathlib import Path
from zipfile import ZIP_DEFLATED, ZipFile, ZipInfo

from public_portable import check_runtime, digest


# Option order on verified CN event photographs.
# These are catalog IDs, not the click positions or the game's configured order.
OBSERVED_ORDERS = {
    "uk_402_s01_01a": (1, 2, 3),
    "uk_402_s01_01b": (1, 2, 3),
    "uk_402_s01_04a": (1, 2, 3),
    "uk_402_s01_04b": (1, 2, 3),
    "uk_402_s01_05a": (1, 2, 3),
    "uk_402_s01_05b": (1, 2, 3),
    "uk_402_s01_05c": (1, 2, 3),
    "uk_402_s01_05d": (1, 2, 3),
    "uk_402_s01_14a": (1, 3, 4),
    "uk_402_s01_14b": (1, 3, 4),
    "uk_402_s01_14c": (1, 3, 4),
}


def cn_rows(path):
    with path.open(encoding="utf-8-sig", newline="") as file:
        return [row for row in csv.DictReader(file) if row["语言"] == "zh-CN"]


def restore_memory_stages(catalog, snapshot):
    tables = snapshot / "表/db"
    text = json.loads((snapshot / "表/text/zhs/text.json").read_bytes())

    def rows(table):
        data = tables / f"encounter(disaster)@{table}.json"
        return {row["id"]: row for row in json.loads(data.read_bytes())}

    stages = rows("encounter")
    options = rows("encounter_option")
    effects = rows("encounter_option_eff")
    events = catalog["events"]
    entries = {row["id"]: row for row in events}
    reference = entries["uk_e04_s02_01a"]

    def rewards(option):
        result = effects[option["success_link_encounter_option_eff_id"]]
        return {key: value for key, value in result.items()
                if key.startswith(("reward", "external_reward", "activate_link"))}

    for suffix in "bcd":
        stage = "uk_e04_s02_01" + suffix
        if stage not in entries:
            name = text[stages[stage]["name"]]
            entry = deepcopy(reference)
            entry.update(id=stage, name=name, displayName=name, stages=[stage],
                         folder=reference["folder"].rsplit("/", 1)[0] + "/" + name)
            for ordinal, option in enumerate(entry["options"], 1):
                source = options[f"{stage}_s{ordinal}"]
                assert source["link_encounter_id"] == stage
                assert rewards(source) == rewards(options[option["id"]]), source["id"]
                label = text[f"encounter_option@simple_flavor_text@{source['id']}"]
                option.update(id=source["id"], sources=[source["id"]], text=label)
            events.insert(events.index(reference) + "abcd".index(suffix), entry)
    # The two photographed boards show all three options in this order.
    for suffix in "bc":
        stage = "uk_e04_s02_01" + suffix
        catalog["bindings"][f"cn-memory-board|{stage}"] = {
            "event": stage, "options": [f"{stage}_s{n}" for n in (1, 2, 3)]
        }


def annotate_equipment(catalog, controls, database, tables):
    event_data = database / "01_事件与分支"
    equipment_data = database / "02_装备与掉落"
    stages = {stage for row in catalog["events"] for stage in [row["id"], *row["stages"]]}
    options = {row["选项ID"]: row for row in cn_rows(event_data / "事件选项.csv")}
    references = {
        (row["效果ID"], row["奖励引用"])
        for row in cn_rows(event_data / "奖励引用.csv")
        if row["类型"] == "REWARD_ID"
    }
    rewards = {row["奖励ID"]: row for row in cn_rows(event_data / "奖励定义.csv")}
    effects = {
        row["id"]: row
        for path in tables.glob("encounter(*)@encounter_option_eff.json")
        for row in json.loads(path.read_bytes())
    }
    with (equipment_data / "条目索引.csv").open(encoding="utf-8-sig", newline="") as file:
        equipment = {row["ID"]: row["简中"] for row in csv.DictReader(file)}
    targets = {}
    for control in controls:
        for item in control.get("equipment", {}).get("items", []):
            for label in {item["id"], item["name"]}:
                targets.setdefault(label, set()).add(item["id"])

    by_stage = {}
    outcomes = {}
    for row in cn_rows(equipment_data / "事件固定装备来源.csv"):
        stage, option_id, effect, reward, item = (
            row[key] for key in ("阶段ID", "选项ID", "效果ID", "奖励ID", "装备ID")
        )
        option = options[option_id]
        if stage not in stages:
            continue
        assert option["阶段ID"] == stage, option_id
        assert effect in (option["成功效果ID"], option["失败效果ID"]), option_id
        assert (effect, reward) in references, option_id
        assert rewards[reward]["类型"] == "EQUIPMENT_ID", reward
        assert rewards[reward]["首个目标引用"] == item, reward
        assert int(rewards[reward]["最少数量"]) >= 1, reward
        names = targets.get(equipment[item], set())
        if option["选项类型"] == "ATTACK":
            assert option_id == stage + "_sa", option_id
            assert option["成功效果ID"] == effect and option["骰值"] == "0", option_id
            assert effects[effect]["external_reward_type"] == "ASSAULT", effect
            assert effects[effect]["external_reward_multiple_link"] != "none", effect
            # The game already applies the option's visibility conditions.
            (target,) = names
            by_stage.setdefault(stage, set()).add(target)
        elif option["选项类型"] == "NORMAL" and len(names) == 1:
            outcomes.setdefault((option_id, effect), set()).update(names)
    catalog["declarationRewards"] = {
        stage: sorted(gear) for stage, gear in sorted(by_stage.items())
    }
    first_floor = {
        row["id"]
        for path in tables.glob("encounter(*)@encounter.json")
        for row in json.loads(path.read_bytes())
        if row.get("use_level_0") == "YES"
    }

    for event in catalog["events"]:
        stage = event["id"]
        if event["map"] and stage in first_floor and stage in by_stage:
            event["declarationFirstFloor"] = True
        for option in event["options"]:
            sources = [key for key in option["sources"] if key in options]
            direct = set().union(
                *(targets.get(name, set()) for name in option.get("directEquipmentNames", []))
            )
            if not sources or not direct:
                continue
            possible = []
            for source in sources:
                row = options[source]
                possible.append(outcomes.get((source, row["成功效果ID"]), set()))
                if int(row["骰值"]) > 0:
                    possible.append(outcomes.get((source, row["失败效果ID"]), set()))
            certain = set.intersection(*possible)
            conditional = (set.union(*possible) - certain) & direct
            if conditional:
                option["conditionalEquipmentNames"] = sorted(conditional)


def build(runtime, database, snapshot, output):
    check_runtime(runtime.read_bytes())
    metadata = json.loads((snapshot / "来源和校验.json").read_bytes())
    if metadata["region"] != "zh-CN" or not metadata["manifestStable"]:
        raise ValueError("需要已核实的国服快照")
    with ZipFile(runtime) as archive:
        contents = {name: archive.read(name) for name in archive.namelist()}
    catalog = json.loads(contents["event_catalog.json"])
    annotate_equipment(
        catalog, json.loads(contents["controls.json"]), database, snapshot / "表/db"
    )
    entries = {entry["id"]: entry for entry in catalog["events"]}
    for stage, order in OBSERVED_ORDERS.items():
        options = [f"{stage}_s{ordinal}" for ordinal in order]
        assert set(options) <= {row["id"] for row in entries[stage]["options"]}, stage
        catalog["bindings"][f"cn-eq-board|{stage}"] = {"event": stage, "options": options}
    restore_memory_stages(catalog, snapshot)
    contents["event_catalog.json"] = (
        json.dumps(catalog, ensure_ascii=False, separators=(",", ":")) + "\n"
    ).encode()
    routes = json.loads(contents["route_private.json"])
    accessories = routes["profiles"]["accessory"]
    # The legacy ring entry would boost unknown events before the floor read
    # on every map, then suppress the boost as soon as floor one is confirmed.
    if accessories.get("只…戒指") == {"event": True, "finish": 1}:
        del accessories["只…戒指"]
    contents["route_private.json"] = (
        json.dumps(routes, ensure_ascii=False, separators=(",", ":")) + "\n"
    ).encode()
    with ZipFile(output, mode="x") as archive:
        for name, content in sorted(contents.items()):
            archive.writestr(ZipInfo(name), content, compress_type=ZIP_DEFLATED, compresslevel=6)
    return {"stageCount": len(catalog["declarationRewards"]), "sha256": digest(output.read_bytes())}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for part in ("runtime", "database", "snapshot", "output"):
        parser.add_argument(part, type=Path)
    print(json.dumps(build(**vars(parser.parse_args()))))
