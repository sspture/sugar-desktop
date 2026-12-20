import { bindFormation } from "./formation.js";
import { catalogArt } from "./catalog-art.js";
import { plannedStopText, planTitle } from "./plan.js";

// The original v3-111 renderer with a local Tauri transport and detached presets.
(async function(){'use strict';
function invoke(name,payload){
 var api=window.__TAURI__||(window.parent!==window&&window.parent.__TAURI__);
 if(!api||!api.core||typeof api.core.invoke!=='function')throw new Error('桌面设置服务不可用');
 return api.core.invoke(name,payload);
}
function notifyParent(type){
 if(window.parent!==window)window.parent.postMessage({type:type},window.location.origin);
}
var boot=await invoke('settings_boot'),values=boot.values,specs=boot.controls,memory=boot.modeChoices,active=Number(values.c22);
const art=catalogArt(invoke);
var autoSaveReady=false,saveTimer,saveInFlight;
var savedPlan,planSnapshot;
document.getElementById('settings-loading').hidden=true;
if(Number(values.c29)===1)values.c29=0;
var equipmentChoices=JSON.parse(JSON.stringify(boot.equipmentChoices));
var seasonOptions=JSON.parse(JSON.stringify(boot.seasonOptions));
var runOptions=JSON.parse(JSON.stringify(boot.runOptions)),routeNodes=boot.routeNodes;
var eventPreferences=JSON.parse(JSON.stringify(boot.eventPreferences||{})),eventCatalog=boot.eventCatalog,eventCategory='全部分类',eventRoot=null,eventEntry=null,eventCombat=boot.eventCombat===true;
var eventRewardPriority=(boot.eventRewardPriority||['copy','remove','credits','flash','reflash']).slice();
var lastSaved=JSON.stringify(settingsSnapshot());
var $=function(id){return document.getElementById(id)};
function clear(el){while(el.firstChild)el.removeChild(el.firstChild)}
var pickerSource=null;
function closePicker(){if($('picker').hidden)return;$('picker').hidden=true;var target=pickerSource&&$(pickerSource);if(target){target.setAttribute('aria-expanded','false');target.focus()}}
$('picker-close').addEventListener('click',closePicker);$('picker').addEventListener('click',function(e){if(e.target===$('picker'))closePicker()});
$('picker').addEventListener('keydown',function(e){if(e.key==='Escape'){e.preventDefault();closePicker();return}var buttons=Array.prototype.slice.call($('picker').querySelectorAll('button'));var i=buttons.indexOf(document.activeElement);if(e.key==='Tab'){e.preventDefault();buttons[(i+(e.shiftKey?-1:1)+buttons.length)%buttons.length].focus()}else if(e.key==='ArrowDown'||e.key==='ArrowUp'){e.preventDefault();buttons[(i+(e.key==='ArrowDown'?1:-1)+buttons.length)%buttons.length].focus()}});
function field(id,title,options,pickerTitle,optionValues,binding){
 var list=options||specs[Number(id.slice(1))-1].options,wrap=document.createElement('div');wrap.className='field';wrap.dataset.field=id;
 var label=document.createElement('label');label.htmlFor=id;label.textContent=title;
 var select=document.createElement('button');label.addEventListener('click',function(e){e.preventDefault();select.click()});wrap.addEventListener('click',function(e){if(e.target===wrap)select.click()});
 function current(){if(binding)return binding.value;if(id.indexOf('s3-')===0)return s3Value(id);if(id==='season-difficulty')return seasonOptions.useCurrentDifficulty?-1:Number(values.c23);if(id==='remembered-map-element')return seasonOptions.useRememberedAttribute===false?Number(values.c42):-1;if(id==='event-category')return eventCategory;if(id==='event-name')return eventRoot;if(id==='event-stage')return eventEntry;return id==='c27'&&Number(values[id])===1?0:Number(values[id])}function valueAt(index){return optionValues?optionValues[index]:index}
 function isSelected(index){var value=current();return Array.isArray(value)?value.indexOf(valueAt(index))>=0:value===valueAt(index)}
 var s3Target=/^s3-(?:(?:gear|marks)-[0-2]|mask)$/.test(id);
 var neutralTarget=id==='c5'||id.indexOf('neutral-card-')===0;
 function display(text){return neutralTarget?text?.trim():text}
 select.type='button';select.className='select';select.dataset.select=id;select.id=id;select.setAttribute('aria-haspopup','listbox');select.setAttribute('aria-expanded','false');var selected=list[optionValues?optionValues.indexOf(current()):current()];
 if(s3Target){
  select.title=display(selected);select.textContent=display(current()||selected||'任意');
 }else if(binding&&Array.isArray(binding.value))select.textContent=binding.value.length?binding.value.map(display).join('、'):binding.empty;
 else select.textContent=id==='c21'&&selected===undefined?specs[20].options[current()].replace('，兼容旧设置',''):display(selected??binding?.empty);
 if(binding&&binding.disabled)select.disabled=true;
 select.addEventListener('click',function(){
  pickerSource=id;$('picker-title').textContent=pickerTitle||title;clear($('picker-list'));
  list.forEach(function(text,i){
   if(id==='c5'&&neutralGoalPanel&&!isSelected(i)&&neutralRows().some(function(row){return row.name===text.trim()}))return;
   var option=document.createElement('button');option.type='button';option.className='picker-option';option.dataset.optionIndex=String(i);option.dataset.optionValue=String(valueAt(i));option.setAttribute('role','option');option.setAttribute('aria-selected',String(isSelected(i)));
   var name=document.createElement('span');name.textContent=neutralTarget?neutralCardLabel(text,display(text)):display(text);option.appendChild(name);
   if(isSelected(i)){var tick=document.createElement('span');tick.textContent='✓';tick.setAttribute('aria-hidden','true');option.appendChild(tick)}
   option.addEventListener('click',function(){
    if(select.disabled)return;
    if(binding){
     closePicker();binding.change(valueAt(i));renderPowers();
     if(Array.isArray(binding.value)&&!$(id).disabled)$(id).click();
     return
    }
    if(id.indexOf('s3-')===0){s3Value(id,valueAt(i));renderPowers()}else if(id==='event-category'){eventCategory=valueAt(i);eventRoot=null;eventEntry=null;renderEvents()}else if(id==='event-name'){eventRoot=valueAt(i);eventEntry=null;renderEvents()}else if(id==='event-stage'){eventEntry=valueAt(i);renderEvents()}else if(id==='remembered-map-element'){seasonOptions.useRememberedAttribute=valueAt(i)===-1;if(!seasonOptions.useRememberedAttribute)values.c42=String(valueAt(i));renderPowers()}else if(id==='season-difficulty'){seasonOptions.useCurrentDifficulty=valueAt(i)===-1;if(!seasonOptions.useCurrentDifficulty){values.c23=String(valueAt(i));memory[active]=values.c23}}else{values[id]=String(valueAt(i));if(id==='c21')seasonOptions[boot.seasonRegistry[seasonOptions.season].power]=valueAt(i)}select.textContent=display(text);if(id==='c18'||id==='c21'||id==='c42')renderPowers();if(id==='c23')memory[active]=values[id];if(id==='c40'){memory[active]=values.c23;renderRoute();renderPowers()}updateSummary();closePicker();
    if(id==='c5'&&neutralGoalPanel){renderNeutralGoals();$('c5').focus()}
   });$('picker-list').appendChild(option)
  });
  $('picker').hidden=false;positionPicker(select);select.setAttribute('aria-expanded','true');var chosen=$('picker-list').querySelector('[aria-selected=true]')||(binding?.empty&&$('picker-list').firstElementChild);if(chosen){chosen.focus();chosen.scrollIntoView({block:'nearest'})}
 });wrap.appendChild(label);wrap.appendChild(select);return wrap
}
function check(id,title,source=values,key=id){var label=document.createElement('label');label.className='check';var input=document.createElement('input');input.type='checkbox';input.id=id;input.checked=source[key]===true;input.addEventListener('change',function(){if(input.disabled){input.checked=source[key]===true;return}source[key]=input.checked;updateRows()});var text=document.createElement('span');text.textContent=title;label.appendChild(input);label.appendChild(text);return label}
function addFields(parent,rows){rows.forEach(function(r){$(parent).appendChild(field(r[0],r[1]))})}
function affixFields(key,otherKey,title,requiring){
 var container=document.createElement('section'),heading=document.createElement('div'),label=document.createElement('h3');
 container.className='affix-list';heading.className='affix-heading';label.textContent=title;
 heading.appendChild(label);container.appendChild(heading);
 var selected=runOptions[key]||{},
     addId=key+'-add',active=boot.codexAffixes.filter(function(row){return selected[row[0]]>0}),
     remaining=boot.codexAffixes.filter(function(row){return !selected[row[0]]&&!(runOptions[otherKey]||{})[row[0]]});
 function refresh(id){runOptions[key]=selected;renderRoute();$(id||addId).focus()}
 if(active.length){
  var clearButton=document.createElement('button');
  clearButton.className='btn';clearButton.type='button';clearButton.id=key+'-clear';
  clearButton.textContent=requiring?'清空必须词条':'清空排除';
  clearButton.onclick=function(){selected={};refresh()};
  heading.appendChild(clearButton);
 }
 active.forEach(function(row){
  var id=key+'-'+row[0],line=document.createElement('div'),remove=document.createElement('button'),
      levels=[1],labels=[(requiring?(row[1]===1?'必须':'≥1级'):(row[1]===1?'排除':'全部排除'))+' · '+affixLevelDescription(row[0],1)];
  for(var i=2;i<=row[1];i++){
   levels.push(i);labels.push('≥'+i+(requiring?'级':'级排除')+' · '+affixLevelDescription(row[0],i))
  }
  line.className='affix-line';
  line.appendChild(field(id,row[2],labels,null,levels,{
   value:selected[row[0]],
   change:function(value){selected[row[0]]=value;refresh(id)}
  }));
  remove.id=id+'-remove';remove.className='btn';remove.type='button';remove.textContent='移除';
  remove.setAttribute('aria-label','移除 '+row[2]);
  remove.onclick=function(){delete selected[row[0]];refresh()};
  line.appendChild(remove);
  var level=selected[row[0]],effect=affixEffects[row[0]];
  if(effect){
   var detail=document.createElement('p');
   detail.className='affix-effect';
   detail.textContent=(row[1]>1?level+('级 · '):'')+affixLevelDescription(row[0],level);
   line.appendChild(detail)
  }
  container.appendChild(line)
 });
 var addTitle=requiring?'添加必须词条':'添加排除词条';
 container.appendChild(field(addId,addTitle,['选择词条'].concat(remaining.map(function(row){return row[2]})),
  addTitle,[''].concat(remaining.map(function(row){return row[0]})),{
   value:'',disabled:!remaining.length,change:function(family){if(family){selected[family]=1;refresh(key+'-'+family)}}
  }));
 return container
}
var affixEffects={
 tyrant:['精英、首领区异形的攻击力与生命值增加{n}%',[10,20,30,40]],
 elite:['追加{n}个精英区',[2,4,6,8]],
 disease:['最大生命值减少{n}%',[20,30,40,50]],
 loss:['战斗中获得的信用点减少{n}%',[40,50,60,70]],
 decay:['从第二回合起，回合开始时，生命值减少{n}%',[3,4,5]],
 rage:['异形每3回合获得士气{n}',[1,2]],
 armor:['异形每3回合获得不屈{n}',[1,2]],
 revenge:['异形死亡时，其他异形获得士气{n}',[1,2]],
 careless:['回合开始时，随机丢掉{n}张卡牌',[1]],
 anxiety:['无法在安全区休息',[]]
};
function affixLevelDescription(family,level){
 var effect=affixEffects[family];
 return effect?effect[0].replace('{n}',effect[1][level-1]):''
}
function minimumPtField(key){
 var value=runOptions[key]??0,choices=value===130?[0,130,140,150,160,170]:[0,140,150,160,170];
 var row=field(key,'最低 PT',choices.map(function(pt){return pt===130?'130 PT（沿用旧设置）':pt?pt+' PT':'不限'}),null,choices,{
  value:value,
  change:function(pt){runOptions[key]=pt;renderRoute();$(key).focus()}
 });
 if(!choices.includes(value))row.querySelector('button').textContent=value+' PT 超出范围，请重新选择';
 return row
}
function destinyPriorityField(){
 var wrap=document.createElement('div'),label=document.createElement('label'),button=document.createElement('button');
 wrap.className='field';label.htmlFor='destiny-order';label.textContent=destinyOrderTitle;
 button.type='button';button.id='destiny-order';button.className='equipment-summary';button.setAttribute('aria-haspopup','dialog');
 updateDestinySummary(button);button.addEventListener('click',function(){openRoute(null,null,true)});
 wrap.appendChild(label);wrap.appendChild(button);return wrap
}
function renderRoute(){clear($('route-fields'));clear($('codex-fields'));clear($('opening-fields'));var zero=active===1,map=boot.maps[Number(values.c40)-1];document.querySelectorAll('[data-mode]').forEach(function(b){b.setAttribute('aria-pressed',String(Number(b.dataset.mode)===active))});
 if(!zero){$('route-fields').appendChild(seasonAttributeRow(seasonAttribute().name));$('route-fields').appendChild(field('season-difficulty','赛季难度',['当前（默认）','难度 I','难度 II','难度 III','难度 IV','难度 V','难度 VI','难度 VII','难度 VIII','难度 IX','难度 X','难度 XI'],null,[-1,0,1,2,3,4,5,6,7,8,9,10]));
 }
 else{
  var target=Number(values.c40),slots=['法典 01','法典 02','法典 03','沿用当前槽位'];
  var mapSelector=field('c40','目标地图',specs[39].options.slice(1,boot.maps.length+1),null,boot.maps.map(function(_,i){return i+1}));
  var route=$('route-fields');
  route.appendChild(mapSelector);
  if(!target)$('c40').textContent='请选择目标地图';
  if(target===10){$('c40').textContent='沿用上次地图（旧设置）';route.appendChild(field('remembered-map-element','赛季属性',['沿用上次属性'].concat(boot.elements),null,[-1].concat(boot.elements.map(function(_,i){return i}))))}
  else if(map&&!map.season)route.appendChild(field('c42','赛季属性'));
  else route.appendChild(seasonAttributeRow(seasonAttribute().name));
  route.appendChild(field('c23','法典槽位',slots));
  route.appendChild(field('c43','合成货币'));
 }
 var openingChoices=['按原策略','固定第一项','只刷移除两张'],openingValues=['auto','first','remove-two'];
 if(boot.neutralCardMetadata){openingChoices.push('开局刷指定中立卡');openingValues.push('neutral-card')}
 $('opening-fields').appendChild(field('opening-event','开局事件',openingChoices,null,openingValues,{
  value:runOptions.openingEvent||'auto',
  change:function(value){runOptions.openingEvent=value;renderRoute();$('opening-event').focus()}
 }));
 if(boot.openingDestinies)$('opening-fields').appendChild(destinyPriorityField());
 var prefix=zero?'codex':'season',conditions=$('codex-fields');
 conditions.appendChild(minimumPtField(prefix+'EntryMinimumPt'));
 $('entry-help').hidden=!boot.codexAffixes;
 if(boot.codexAffixes){
  var required=prefix+'AffixRequirements',excluded=prefix+'AffixExclusions';
  conditions.appendChild(affixFields(required,excluded,'必须词条',true));
  conditions.appendChild(affixFields(excluded,required,'排除词条',false));
 }
 $('observation-note').hidden=zero||!(runOptions.seasonEntryMinimumPt||
  Object.keys(runOptions.seasonAffixRequirements||{}).length||Object.keys(runOptions.seasonAffixExclusions||{}).length);
 updateSummary()}
function updateSummary(){var destiny=$('destiny-order');if(destiny)updateDestinySummary(destiny);var text=active===0?'赛季 · '+(seasonOptions.useCurrentDifficulty?'当前难度':'难度 '+(Number(values.c23)+1)):'卡厄思 · '+(Number(values.c40)===0?'请选择目标地图':specs[39].options[Number(values.c40)]);$('summary').textContent=text;markChanged()}
document.querySelectorAll('[data-mode]').forEach(function(b){b.addEventListener('click',function(){
 var next=Number(b.dataset.mode);
 if(next!==active){
  if(active===1)rememberCodexSeason();
  memory[active]=values.c23;active=next;values.c22=String(active);values.c23=memory[active];
  renderRoute();renderPowers();
 }
})});
function showPage(page){closePicker();if(page==='events'){renderEvents()}document.querySelectorAll('.form-section').forEach(function(section){section.hidden=section.id!=='page-'+page});document.querySelectorAll('[data-page]').forEach(function(button){button.setAttribute('aria-selected',String(button.dataset.page===page))});document.querySelector('.content').scrollTop=0}
document.querySelectorAll('[data-page]').forEach(function(button){
 button.addEventListener('click',function(){
  showPage(button.dataset.page);
  if(!button.closest('.nav-tabs'))document.querySelector('.nav-tabs [aria-selected="true"]').focus();
 });
});
const openFormation=bindFormation({
 host:$('actor-field'),dialog:$('formation-dialog'),roster:boot.formationRoster,options:runOptions,
 legacyActor:()=>Number(values.c2),preview:payload=>invoke('settings_action',{action:'preview_formation',payload}),
 save:markChanged,avatar:art.avatar
});
addFields('common-fields',[['c24','玩法模式']]);
var routeField=document.createElement('div');routeField.className='field';var routeLabel=document.createElement('label');routeLabel.htmlFor='route-order';routeLabel.textContent='常规路线权重';routeField.appendChild(routeLabel);var routeButton=document.createElement('button');routeButton.type='button';routeButton.id='route-order';routeButton.className='equipment-summary';routeButton.setAttribute('aria-haspopup','dialog');routeField.appendChild(routeButton);$('common-strategy').appendChild(routeField);
var editingRouteSeason=null,editingRouteStage=null,editingDestiny=false,s3RouteStage='prepareOctopus';
var s3RouteStages={prepareOctopus:'备章鱼位刻印',huntOctopus:'追章鱼',shopAndHunt:'补刻印兼找章鱼',engraving:'补装备刻印',mask:'补面具',finish:'达标收尾'};
var destinyOrderTitle='开局命运优先顺序';
function availableDestinies(){
 var selected=seasonAttribute(),tag=selected.season?'ds0'+selected.season:'',pool=boot.openingDestinies;
 return Object.keys(pool).filter(function(name){
  var tags=pool[name].tags;
  if(selected.inherited)return tags.length===0;
  if(tags.indexOf(tag+'_ban')!==-1)return false;
  return tags.indexOf(tag)!==-1||tags.every(function(value){return value.endsWith('_ban')})
 })
}
function visibleDestinyOrder(available){
 return (runOptions.destinyPriority||[]).filter(function(name){return available.indexOf(name)!==-1})
}
function recommendedDestinies(available){
 return (boot.recommendedDestinies||[]).filter(name=>available.includes(name))
}
function updateDestinySummary(button){
 var order=visibleDestinyOrder(availableDestinies());
 button.textContent=order.length?order.join(' → '):'按当前目标自动选';
 button.title=button.textContent
}
function routeOrderButton(){return editingDestiny?$('destiny-order'):editingRouteStage?$('s3-stage-route-order'):editingRouteSeason===null?routeButton:$('season-route-order')}
function s3Strategy(){return seasonOptions.s3.routeMode==='custom'?seasonOptions.s3:boot.s3EfficiencyPreset}
function applyS3Efficiency(){return Object.assign(seasonOptions.s3,boot.s3EfficiencyPreset,{stageRoutes:{},stageWeights:{},simpleMode:false})}
function editableS3Strategy(){return seasonOptions.s3.routeMode==='custom'?seasonOptions.s3:applyS3Efficiency()}
function routeWeightSummary(saved,legacy,empty){
 if(!saved)return legacy.length?'旧优先级 · '+legacy.map(i=>routeNodes[i]).join(' → '):empty;
 return saved.map((weight,i)=>({weight,i})).filter(row=>row.weight>0).sort((a,b)=>b.weight-a.weight)
  .map(row=>routeNodes[row.i]+' '+row.weight).join(' · ')||'自定义 · 全部 0 分'
}
function stageWeights(stage){return (s3Strategy().stageWeights||{})[stage]}
function stageOrder(stage){return (s3Strategy().stageRoutes||{})[stage]||[]}
function renderS3StageSummary(stage,button,note){
 button.textContent=routeWeightSummary(stageWeights(stage),stageOrder(stage),'友纪推荐 · 随阶段调整');
 button.title=button.textContent;
 note.textContent=boot.s3StageRouteNotes[stage];
 note.hidden=Boolean(stageWeights(stage))
}
function routeWeightSettings(){
 if(editingRouteStage)return {saved:stageWeights(editingRouteStage),legacy:stageOrder(editingRouteStage)};
 if(editingRouteSeason===null)return {saved:runOptions.routeWeights,legacy:runOptions.routePriority};
 return {saved:(seasonOptions.routeWeights||{})[editingRouteSeason],legacy:seasonOptions.routePriority[editingRouteSeason]||[]}
}
function routeWeightSummaryForSeason(season){
 var inherited=runOptions.routeWeights||(season!=='3'&&runOptions.routePriority.length);
 return routeWeightSummary((seasonOptions.routeWeights||{})[season],seasonOptions.routePriority[season]||[],inherited?'沿用常规路线':'友纪推荐 · 动态权重')
}
function updateWeightSummary(){
 var button=routeOrderButton(),settings=routeWeightSettings();
 if(editingRouteStage)renderS3StageSummary(editingRouteStage,button,$('s3-stage-route-note'));
 else {
  button.textContent=editingRouteSeason===null?routeWeightSummary(settings.saved,settings.legacy,'友纪推荐 · 动态权重'):routeWeightSummaryForSeason(editingRouteSeason);
  button.title=button.textContent
 }
 $('route-priority-title').textContent=settings.saved?'自定义权重 · 分数相加，0 分的节点仍可经过。':
  (settings.legacy.length?'当前按原优先级选路':button.textContent)+'。修改下方参考分数后启用自定义权重。';
 $('route-auto').disabled=!settings.saved&&!settings.legacy.length
}
function storeRouteWeights(weights){
 if(editingRouteStage){
  var policy=editableS3Strategy();
  var stages=policy.stageWeights||(policy.stageWeights={});
  if(weights)stages[editingRouteStage]=weights;else delete stages[editingRouteStage];
  if(policy.stageRoutes)delete policy.stageRoutes[editingRouteStage]
 }else if(editingRouteSeason===null){
  if(weights)runOptions.routeWeights=weights;else delete runOptions.routeWeights;
  runOptions.routePriority=[];
  var seasonButton=$('season-route-order');
  if(seasonButton)seasonButton.title=seasonButton.textContent=routeWeightSummaryForSeason(seasonButton.dataset.season)
 }else{
  if(editingRouteSeason==='3'&&seasonOptions.s3.simpleMode!==true)editableS3Strategy();
  var seasons=seasonOptions.routeWeights||(seasonOptions.routeWeights={});
  if(weights)seasons[editingRouteSeason]=weights;else delete seasons[editingRouteSeason];
  if(Number(editingRouteSeason)>=3)seasonOptions.routePriority[editingRouteSeason]=[]
 }
 markChanged();updateWeightSummary()
}
function renderWeightEditor(){
 var settings=routeWeightSettings(),weights=settings.saved;
 if(!weights){
  // Only a deliberate edit materializes a custom array. Unset weights remain dynamic.
  weights=settings.legacy.length||editingRouteStage?routeNodes.map(()=>0):
   editingRouteSeason!==null&&runOptions.routeWeights?runOptions.routeWeights.slice():[10,35,45,40,80,50,75,65];
  var preset=settings.legacy.slice();
  if(editingRouteStage)preset=preset.concat(boot.s3DefaultStageRoutes[editingRouteStage].filter(node=>!preset.includes(node)));
  preset.forEach((node,index)=>{weights[node]=100-index*10})
 }
 $('route-title').textContent=editingRouteStage?s3RouteStages[editingRouteStage]+' · 路线权重':editingRouteSeason===null?'常规路线权重':'S'+editingRouteSeason+' 专属路线权重';
 $('route-auto').textContent='恢复推荐';
 updateWeightSummary();
 routeNodes.forEach(function(name,index){
  var row=document.createElement('label'),label=document.createElement('span'),input=document.createElement('input');
  row.className='route-weight-row';label.textContent=name;
  input.type='number';input.min='0';input.max='100';input.step='1';input.required=true;input.value=weights[index];
  input.dataset.routeWeight=String(index);
  input.addEventListener('change',function(){
   if(!input.validity.valid){input.value=weights[index];return}
   var score=Number(input.value);
   if(weights[index]===score&&routeWeightSettings().saved)return;
   weights=weights.slice();weights[index]=score;storeRouteWeights(weights)
  });
  input.addEventListener('keydown',function(event){if(event.key==='Enter'){event.preventDefault();input.blur()}});
  row.append(label,input);$('route-priority').appendChild(row)
 })
}
function closeRoute(){if($('route-editor').hidden)return;$('route-editor').hidden=true;var button=routeOrderButton();if(button)button.focus()}
function saveDestinyOrder(order){
 var available=$('route-available'),priority=$('route-priority'),availableTop=available.scrollTop,priorityTop=priority.scrollTop;
 var shown=availableDestinies(),position=0,result=[];
 (runOptions.destinyPriority||[]).forEach(function(name){
  if(shown.indexOf(name)===-1)result.push(name);
  else if(position<order.length)result.push(order[position++])
 });
 runOptions.destinyPriority=result.concat(order.slice(position));
 markChanged();renderRouteOrder();available.scrollTop=availableTop;priority.scrollTop=priorityTop
}
function openRoute(season,stage,destiny){
 editingRouteSeason=season;editingRouteStage=stage||null;editingDestiny=destiny===true;closePicker();renderRouteOrder();$('route-editor').hidden=false;$('route-close').focus()
}
function renderRouteOrder(){
 $('route-editor').dataset.weighted=String(!editingDestiny);$('route-node-types').hidden=!editingDestiny;
 clear($('route-available'));clear($('route-priority'));
 if(!editingDestiny){renderWeightEditor();return}
 var keys=availableDestinies(),order=visibleDestinyOrder(keys);updateDestinySummary(routeOrderButton());
 $('route-title').textContent=destinyOrderTitle;
 $('route-node-title').textContent='可选命运';
 $('route-priority-title').textContent='选择顺序';
 $('route-auto').textContent='恢复推荐';$('route-auto').disabled=JSON.stringify(order)===JSON.stringify(recommendedDestinies(keys));
 function showEffect(el,id){
  var row=boot.openingDestinies[id],detail=document.createElement('small');
  detail.className='destiny-effect';detail.textContent=row.effectCN;
  el.appendChild(detail)
 }
 keys.forEach(function(id){
  var button=document.createElement('button'),selected=order.includes(id);
  button.type='button';button.className='equipment-option';button.dataset.routeOption=String(id);
  button.setAttribute('role','checkbox');button.setAttribute('aria-checked',String(selected));
  button.textContent=(selected?'☑  ':'☐  ')+id;showEffect(button,id);
  button.addEventListener('click',function(){var next=order.slice(),index=next.indexOf(id);if(index<0)next.push(id);else next.splice(index,1);saveDestinyOrder(next)});
  $('route-available').appendChild(button)
 });
 if(!order.length){
  var empty=document.createElement('p');
  empty.textContent='没有指定命运时，按当前目标自动选。';
  $('route-priority').appendChild(empty)
 }
 order.forEach(function(id,index){
  var row=document.createElement('div'),label=document.createElement('span'),name=id;
  row.className='equipment-order';row.dataset.routeChosen=String(id);
  label.textContent=(index+1)+'. '+name;showEffect(label,id);row.appendChild(label);
  var actions=[['↑','上移',-1],['↓','下移',1],['×','移除',0]];
  actions.forEach(function(action){var button=document.createElement('button');button.type='button';button.className='btn';button.textContent=action[0];button.dataset.move=String(action[2]);button.setAttribute('aria-label',name+action[1]);button.disabled=action[2]===-1&&index===0||action[2]===1&&index===order.length-1;button.addEventListener('click',function(){var next=order.slice();next.splice(index,1);if(action[2])next.splice(index+action[2],0,id);saveDestinyOrder(next)});row.appendChild(button)});$('route-priority').appendChild(row)
 })
}
routeButton.addEventListener('click',function(){openRoute(null)});
$('route-close').addEventListener('click',closeRoute);
$('route-auto').addEventListener('click',function(){if(editingDestiny)saveDestinyOrder(recommendedDestinies(availableDestinies()));else {storeRouteWeights(null);renderRouteOrder()}$('route-close').focus()});
$('route-editor').addEventListener('keydown',function(event){
 if(event.key==='Escape'){event.preventDefault();const active=document.activeElement;if(active&&active.matches('[data-route-weight]'))active.blur();closeRoute()}
 else if(event.key==='Tab'){
  var controls=Array.from(this.querySelectorAll('button:not(:disabled),input:not(:disabled)')).filter(el=>!el.closest('[hidden]')),index=controls.indexOf(document.activeElement);
  event.preventDefault();controls[(index+(event.shiftKey?-1:1)+controls.length)%controls.length].focus()
 }
});
renderRouteOrder();
var equipmentFields={weapon:{index:8,target:'c9',enable:'c7',required:'c8',title:'武器'},armor:{index:11,target:'c12',enable:'c10',required:'c11',title:'防具'},accessory:{index:14,target:'c15',enable:'c13',required:'c14',title:'饰品'}};
const targetStandards=['优先','必达'];
function target(parent,enable,target,required,name,extra,indices){
 var row=document.createElement('div');row.className='target-row'+(extra?' sub-row':'');row.dataset.enable=enable;row.appendChild(check(enable,name));
 if(specs[Number(target.slice(1))-1].equipment){
  row.classList.add('equipment-target');var button=document.createElement('button');button.type='button';button.id=target;button.className='equipment-summary';button.setAttribute('aria-haspopup','dialog');button.setAttribute('aria-label','选择'+name);
  var slot=Object.keys(equipmentFields).find(function(key){return equipmentFields[key].target===target});button.addEventListener('click',function(){openEquipment(slot)});row.appendChild(button);row.appendChild(field(required,'判定标准',targetStandards,name+'判定标准'))
 }else{
  var options=indices?indices.map(function(i){return specs[Number(target.slice(1))-1].options[i].replace('记忆:效果依照预设构筑','').replace(':','：')}):null;
  var box=field(target,parent==='season-rows'?'上次选择':'目标',options,name+'选项',indices);if(extra){var pair=field(extra,'卡牌数量',null,name+'数量');box.appendChild(pair)}row.appendChild(box);row.appendChild(field(required,'判定标准',targetStandards,name+'判定标准'))
 }
 $(parent).appendChild(row)
}
addFields('equipment-policy',[['c44','非目标装备处理']]);var octopusLabel=document.createElement('label'),octopusInput=document.createElement('input'),octopusText=document.createElement('span');octopusLabel.className='check';octopusInput.type='checkbox';octopusInput.id='octopus-retry';octopusInput.checked=runOptions.octopusRetry===true;octopusText.textContent='章鱼未出目标时重刷';octopusInput.addEventListener('change',function(){runOptions.octopusRetry=this.checked;renderOctopusExit();markChanged()});octopusLabel.appendChild(octopusInput);octopusLabel.appendChild(octopusText);$('equipment-policy').appendChild(octopusLabel);
var octopusFirstFloor=document.createElement('label'),octopusFirstFloorInput=document.createElement('input'),octopusFirstFloorText=document.createElement('span');
$('equipment-policy').appendChild(check('octopus-pause-on-target','刷出指定章鱼装备时暂停',runOptions,'octopusPauseOnTarget'));
octopusFirstFloor.className='check';octopusFirstFloorInput.type='checkbox';octopusFirstFloorInput.id='octopus-first-floor';octopusFirstFloorInput.checked=runOptions.octopusMissingFirstFloor===true;octopusFirstFloorText.textContent='首层未遇章鱼时重刷';octopusFirstFloorInput.addEventListener('change',function(){runOptions.octopusMissingFirstFloor=this.checked;renderOctopusExit();markChanged()});octopusFirstFloor.appendChild(octopusFirstFloorInput);octopusFirstFloor.appendChild(octopusFirstFloorText);$('equipment-policy').appendChild(octopusFirstFloor);
var octopusExit=document.createElement('div');$('equipment-policy').appendChild(octopusExit);
function renderOctopusExit(){
 clear(octopusExit);octopusExit.hidden=!runOptions.octopusRetry&&!runOptions.octopusMissingFirstFloor;
 if(octopusExit.hidden)return;
 octopusExit.appendChild(field('octopus-exit-mode','章鱼重刷退出方式',['按章节（赛季直接退，零式无伤退）','直接退（下个分路）','无伤退（航路点或 Boss 前商店）'],'章鱼重刷退出方式',['','direct','safe'],{
  value:runOptions.octopusExitMode||'',
  change:function(mode){runOptions.octopusExitMode=mode;markChanged()}
 }));
}
target('equipment-rows','c7','c9','c8','武器');target('equipment-rows','c10','c12','c11','防具');target('equipment-rows','c13','c15','c14','饰品');
var neutralGoalPanel=null;
if(boot.neutralCardMetadata){
 var neutralSection=document.createElement('section');neutralSection.className='neutral-goals';
 neutralSection.appendChild(check('c3','中立卡'));
 neutralGoalPanel=document.createElement('div');neutralGoalPanel.hidden=!values.c3;
 neutralSection.appendChild(neutralGoalPanel);$('power-rows').appendChild(neutralSection);
 renderNeutralGoals();
}else target('power-rows','c3','c5','c4','中立卡','c6');
function neutralRows(){return runOptions.neutralCardGoals||[]}
function primaryNeutralCard(){return specs[4].options[Number(values.c5)].trim()}
function openingSummary(){
 var attr=seasonAttribute(),element=attr.element??attr.season??0;
 var names=values.c3?[primaryNeutralCard()].concat(neutralRows().map(function(row){return row.name})):[];
 var name=names.find(function(n){return boot.neutralCardMetadata?.[n]?.openingElements?.includes(element)});
 var prefix=attr.inherited?'按预设估计，进图后以实际法典为准。':'';
 return prefix+(name?'开局刷「'+name+'」，未出则重开。':'当前开局卡池没有可刷目标，不会为中立卡重开。')
}
function neutralCardLabel(name,label){
 var card=boot.neutralCardMetadata?.[name.trim()];
 if(!card)return label;
 var rarities={common:'普通',rare:'稀有',legend:'传说',unique:'唯一'};
 var rarity=card.rarity==='event'?['事件专属',rarities[card.gameRarity],card.maps?.length===1?card.maps[0]:'多地图'].filter(Boolean).join(' · '):rarities[card.rarity];
 return rarity?label+'（'+rarity+'）':label
}
function renderNeutralGoals(){
 var rows=neutralRows(),names=specs[4].options.map(function(name){return name.trim()});
 function choices(except){
  var used=new Set([primaryNeutralCard()]);
  rows.forEach(function(row,i){if(i!==except)used.add(row.name)});
  return names.filter(function(name){return !used.has(name)})
 }
 function addRow(card,count,standard){
  var row=document.createElement('div');row.className='neutral-goal-row';
  row.append(card,count,standard);neutralGoalPanel.appendChild(row);return row
 }
 function change(row,key,value,id){row[key]=value;renderNeutralGoals();markChanged();$(id).focus()}
 clear(neutralGoalPanel);
 addRow(field('c5','第一张目标卡',null,'选择中立卡'),field('c6','张数'),field('c4','判定标准',targetStandards));
 rows.forEach(function(row,i){
  var id='neutral-card-'+i,options=choices(i),amount='neutral-count-'+i,standard='neutral-required-'+i;
  var entry=addRow(
   field(id,'目标卡',options,'选择中立卡',options,{value:row.name,change:function(value){change(row,'name',value,id)}}),
   field(amount,'张数',specs[5].options,null,[1,2,3,4],{value:row.count,change:function(value){change(row,'count',value,amount)}}),
   field(standard,'判定标准',targetStandards,null,[false,true],{value:row.required,change:function(value){change(row,'required',value,standard)}})
  );
  var remove=document.createElement('button');remove.type='button';remove.className='btn';remove.textContent='移除';remove.setAttribute('aria-label','移除 '+row.name);
  remove.onclick=function(){rows.splice(i,1);renderNeutralGoals();markChanged();($('neutral-card-'+i)||$('neutral-add')).focus()};
  entry.appendChild(remove)
 });
 var add=document.createElement('button');add.type='button';add.className='btn';add.id='neutral-add';add.textContent='添加中立卡目标';add.disabled=!choices().length;
 add.onclick=function(){
  var available=choices();if(!available.length)return;
  if(!runOptions.neutralCardGoals)runOptions.neutralCardGoals=rows;
  rows.push({name:available[0],count:1,required:false});renderNeutralGoals();markChanged();
  var added=$('neutral-card-'+(rows.length-1));added.scrollIntoView({block:'nearest'});added.click()
 };
 neutralGoalPanel.appendChild(add)
}
function rememberSeasonTargets(){
 if(!seasonOptions.targetEnabled)seasonOptions.targetEnabled={
  engraving:seasonOptions.season===3&&values.c17===true,
  mask:seasonOptions.season===3&&values.c20===true,
  memory:seasonOptions.season===5&&values.c20===true
 };
 return seasonOptions.targetEnabled
}
function setSeasonTarget(key,enabled){
 rememberSeasonTargets()[key]=enabled;
 values[key==='engraving'?'c17':'c20']=enabled
}
function s3Value(id,value){
 var data=seasonOptions.s3;
 if(id==='s3-farm-action'){if(value!==undefined)data.onGoal=value;return data.onGoal||'continue'}
 var gear=id.indexOf('s3-gear-')===0,enabled=values[gear?'c17':'c20']===true;
 var key=gear?'gear':'marks',index=Number(id.slice(-1));
 if(id.indexOf('-strict-')>=0){
  var standards=gear?'gearStrict':'markStrict';
  var flags=data[standards]||data[key].map(function(){return Number(values[gear?'c16':'c19'])===1});
  if(value!==undefined){flags[index]=value;data[standards]=flags}
  return flags[index]
 }
 if(value!==undefined){
  // A cleared mask retains the player's draft. Disabled legacy presets can
  // also contain a sample mask and marks, which must not activate together.
  if(!enabled&&(gear||data.mask))data[key]=data[key].map(function(){return ''});
  if(id==='s3-mask')data.mask=value;else data[key][index]=value;
  if(!gear){
   var legacy=boot.seasonRegistry[3].legacyMask;
   seasonOptions.mask=legacy[data.mask];values.c21=String(seasonOptions.mask)
  }
  enabled=gear?data.gear.some(Boolean):Boolean(data.mask);
  setSeasonTarget(gear?'engraving':'mask',enabled)
 }
 return enabled?(id==='s3-mask'?data.mask:data[key][index]):''
}
function applySeasonTargets(season){
 var saved=rememberSeasonTargets();
 values.c17=season===3&&saved.engraving;values.c20=season===3&&saved.mask||season===5&&saved.memory;
 var power=boot.seasonRegistry[season].power;
 if(power){
  values.c21=String(seasonOptions[power]);
  values.c19=seasonOptions[power+'Strict']?'1':'0'
 }
}
function powerStandard(power,label,title){
 var key=power+'Strict';
 return field('c19',label,targetStandards,title,[false,true],{
  value:seasonOptions[key],change:function(strict){seasonOptions[key]=strict}
 })
}
function selectSeason(season){if(season===seasonOptions.season)return;applySeasonTargets(season);seasonOptions.season=season;renderPowers()}
function seasonAttribute(){
 var registry=boot.seasonRegistry,map=boot.maps[Number(values.c40)-1],season,element;
 if(active===0){
  season=Object.keys(registry).find(function(id){return registry[id].current});
  element=registry[season].element;
 }else if(map||Number(values.c40)===10&&seasonOptions.useRememberedAttribute===false){
  element=map&&map.season?map.element:Number(values.c42);
  season=Object.keys(registry).find(function(id){return registry[id].element===element});
 }else{
  season=seasonOptions.codexSeason||seasonOptions.season;
  element=registry[season].element;
  return {season:Number(season),name:Number(values.c40)===0?'请选择目标地图':'沿用上次属性',inherited:true};
 }
 return {season:Number(season)||null,element:element,name:boot.elements[element]};
}
function rememberCodexSeason(){var season=seasonAttribute().season;if(season)seasonOptions.codexSeason=season}
function seasonAttributeRow(name){
 var row=document.createElement('div'),label=document.createElement('span'),value=document.createElement('b');
 row.className='field season-attribute';label.textContent='赛季属性';value.textContent=name;
 row.appendChild(label);row.appendChild(value);return row;
}
function s3CustomPolicy(seasonRoute){
 var panel=document.createElement('div');panel.id='s3-custom-policy';
 var policy=s3Strategy(),simple=seasonOptions.s3.simpleMode===true;
 function option(id,label,key,labels,choices,defaultValue,hidden){
  if(hidden)return;
  var current=policy[key]===undefined?defaultValue:policy[key];
  panel.appendChild(field(id,label,labels,label,choices,{
   value:current,
   change:function(value){if(value!==current)editableS3Strategy()[key]=value}
  }));
 }
 function heading(text){var title=document.createElement('h3');title.textContent=text;panel.appendChild(title)}
 var toolbar=document.createElement('div');toolbar.className='s3-strategy-actions';
 var preset=document.createElement('button');preset.type='button';preset.id='s3-apply-efficiency';preset.className='btn';preset.textContent='套用效率优先';
 var mode=document.createElement('button');mode.type='button';mode.id='s3-simple-mode';mode.className='btn';mode.textContent=simple?'切回高级模式':'简单模式';
 mode.addEventListener('click',function(){
  seasonOptions.s3.simpleMode=!simple;renderPowers();$('s3-simple-mode').focus()
 });
 var confirmation=document.createElement('div'),message=document.createElement('p'),actions=document.createElement('div');
 confirmation.id='s3-efficiency-confirm';confirmation.className='profile-confirm';confirmation.hidden=true;
 confirmation.setAttribute('role','group');confirmation.setAttribute('aria-label','确认套用效率优先');
 preset.setAttribute('aria-controls',confirmation.id);preset.setAttribute('aria-expanded','false');
 message.textContent=(simple?'套用后会切到高级模式。':'')+'套用会重置自定义的阶段路线，并替换选路、重开和消费设置。';actions.className='actions';
 var cancel=document.createElement('button'),accept=document.createElement('button');
 cancel.type=accept.type='button';cancel.className='btn';accept.className='btn primary';
 cancel.id='s3-efficiency-cancel';cancel.textContent='取消';accept.id='s3-efficiency-accept';accept.textContent='确认套用';
 actions.appendChild(cancel);actions.appendChild(accept);confirmation.appendChild(message);confirmation.appendChild(actions);
 preset.addEventListener('click',function(){
  if(preset.disabled)return;
  var template=boot.s3EfficiencyPreset,current=s3Strategy();
  var changes=Object.keys(template).some(function(key){
   return key==='stageRoutes'?Object.keys(current.stageRoutes||{}).length>0||Object.keys(current.stageWeights||{}).length>0:current[key]!==template[key]
  });
  if(!simple&&!changes)return;
  confirmation.hidden=false;preset.setAttribute('aria-expanded','true');cancel.focus()
 });
 cancel.addEventListener('click',function(){
  confirmation.hidden=true;preset.setAttribute('aria-expanded','false');preset.focus()
 });
 accept.addEventListener('click',function(){
  if(confirmation.hidden||preset.disabled)return;
  applyS3Efficiency();
  s3RouteStage='prepareOctopus';renderPowers();$('s3-apply-efficiency').focus()
 });
 toolbar.appendChild(preset);toolbar.appendChild(mode);panel.appendChild(toolbar);panel.appendChild(confirmation);
 if(simple){
  var note=document.createElement('p');note.textContent='优先买装，第二个传送点后删卡、冥想，按目标进度重刷。';
  panel.appendChild(note);panel.appendChild(seasonRoute);return panel
 }
 option('s3-route-style','选路方式','routeStyle',['全程一套权重','按目标阶段'],['fixed','stages'],'fixed');
 if(policy.routeStyle==='stages'){
  var stages=Object.keys(s3RouteStages);
  panel.appendChild(field('s3-route-stage','路线阶段',stages.map(function(key){return s3RouteStages[key]}),'选择要编辑的阶段',stages,{
   value:s3RouteStage,change:function(value){s3RouteStage=value}
  }));
  var stageRoute=document.createElement('button');stageRoute.type='button';stageRoute.id='s3-stage-route-order';stageRoute.className='equipment-summary';
  stageRoute.setAttribute('aria-haspopup','dialog');stageRoute.setAttribute('aria-label',s3RouteStages[s3RouteStage]+'的路线权重');
  var note=document.createElement('p');note.id='s3-stage-route-note';note.className='readonly';
  renderS3StageSummary(s3RouteStage,stageRoute,note);
  stageRoute.addEventListener('click',function(){openRoute('3',s3RouteStage)});panel.appendChild(stageRoute);panel.appendChild(note)
 }else panel.appendChild(seasonRoute);
 option('s3-reward-priority','目标奖励标记','rewardPriority',['按节点权重','目标奖励优先'],['order','target'],'order');
 heading('重开门槛');
 var minimums=[0,-1,1,2,3],fixedMinimums=['至少 1 枚严苛刻印','至少 2 枚严苛刻印','至少 3 枚严苛刻印'];
 option('s3-floor-1-retry','首层首领前','floor1Minimum',['继续刷','设了至少 2 枚严苛刻印且当前 0 枚时重开'].concat(fixedMinimums),minimums,0);
 option('s3-waypoint-2-retry','第二航路后','waypoint2Minimum',['继续刷','设了至少 2 枚严苛刻印且仍缺至少 2 枚时重开'].concat(fixedMinimums),minimums,0);
 option('s3-waypoint-2-octopus','章鱼例外','waypoint2OctopusException',['仅有 1 枚时，已穿目标章鱼装备，或章鱼目标部位已有严苛刻印且还未遇到章鱼，则继续','只看刻印数量'],[true,false],true,!policy.waypoint2Minimum);
 heading('商店与安全区');
 option('s3-shop-removal-timing','商店删卡','shopRemovalTiming',['满足条件就删卡','第二航路后删卡','关闭'],['normal','after-waypoint','off'],'normal');
 option('s3-shop-gear-first','商店顺序','shopOrder',['先删卡','缺严苛刻印时先看装备','始终先看装备'],['removal','strict','gear'],'removal',policy.shopRemovalTiming==='off');
 option('s3-meditation-timing','付费重闪','meditationTiming',['满足冥想条件即可重闪','二航放行并逛店后'],['normal','after-waypoint'],'normal');
 option('s3-opening-messenger','传令兵无预设时','openingMessengerFirst',['按常规事件策略','优先第一项'],[false,true],false);
 return panel
}
function seasonRouteButton(season){
 var button=document.createElement('button');
 button.type='button';button.id='season-route-order';button.dataset.season=season;button.className='equipment-summary';
 button.setAttribute('aria-haspopup','dialog');button.setAttribute('aria-label','S'+season+' 专属路线权重');
 button.textContent=routeWeightSummaryForSeason(season);button.title=button.textContent;
 button.addEventListener('click',function(){openRoute(season)});
 return button
}
function renderPowers(){
 renderOctopusExit();
 var attribute=seasonAttribute();
 if(attribute.season&&attribute.season!==seasonOptions.season){selectSeason(attribute.season);return}
 clear($('season-fields'));clear($('season-rows'));clear($('season-strategy'));
 var rule=boot.seasonRegistry[attribute.season];
 $('season-strategy').closest('.panel').hidden=!rule&&![1,2].includes(attribute.element);
 $('season-fields').appendChild(seasonAttributeRow(attribute.inherited?boot.elements[rule.element]+'（预设）':attribute.name));
 $('season-strategy-title').textContent=rule?'S'+attribute.season+' 专属策略':[1,2].includes(attribute.element)?'S'+attribute.element+' 路线策略':'赛季策略';
 if(!rule){
  rememberSeasonTargets();values.c17=false;values.c20=false;
  $('season-rows').textContent=attribute.name&&attribute.name===boot.elements[1]
   ?'S1 定向禁忌卡刷取暂未在正式版开放。'
   :'此属性暂无专属目标。';
  if([1,2].includes(attribute.element))$('season-strategy').appendChild(seasonRouteButton(String(attribute.element)));
  updateRows();return
 }
 applySeasonTargets(attribute.season);
 var s3=seasonOptions.season===3;
 var seasonRoute=seasonRouteButton(String(attribute.season));
 $('season-strategy').appendChild(s3?s3CustomPolicy(seasonRoute):seasonRoute);
 if(attribute.season===5){
  var bosses=rule.finalBosses,bossIds=Object.keys(bosses);
  var labels=['自动选择'].concat(bossIds.map(function(id){return bosses[id][0]}));
  $('season-strategy').appendChild(field('s5-final-boss','首领选择',labels,null,['auto'].concat(bossIds),{
   value:seasonOptions.s5Boss||'auto',change:function(value){seasonOptions.s5Boss=value}
  }));
  $('season-strategy').appendChild(check('s5-pause-final-shop','存档达标后，在最终首领前商店暂停',seasonOptions,'s5PauseQualifiedFinalShop'));
 }
 if(rule.targets.indexOf('engraving')>=0){
  var farmRow=field('s3-farm-action','局内严苛目标达标后',['继续本局','暂停接管'],'达标后动作',['continue','pause']);$('season-strategy').appendChild(farmRow);
  var engravingPreference=document.createElement('label'),engravingInput=document.createElement('input'),engravingText=document.createElement('span');engravingPreference.className='check';engravingInput.type='checkbox';engravingInput.id='s3-engraving-events-first';engravingInput.checked=seasonOptions.engravingEventsFirst===true;engravingText.textContent='优先装备刻印事件';engravingInput.addEventListener('change',function(){seasonOptions.engravingEventsFirst=this.checked;markChanged()});engravingPreference.appendChild(engravingInput);engravingPreference.appendChild(engravingText);$('season-strategy').appendChild(engravingPreference);
  [['装备刻印','c17','gear'],['人格面具','c20','mask']].forEach(function(spec){
   var panel=document.createElement('section'),heading=document.createElement('div');panel.className='s3-goal';heading.className='goal-heading';var title=document.createElement('h2');title.textContent=spec[0];heading.appendChild(title);panel.appendChild(heading);
   var row=document.createElement('div');row.className='s3-target-row';panel.appendChild(row);$('season-rows').appendChild(panel);
   var fields=spec[2]==='gear'?[['s3-gear-0','刻印一','gear'],['s3-gear-1','刻印二','gear'],['s3-gear-2','刻印三','gear']]:[['s3-mask','面具','mask'],['s3-marks-0','刻印一','marks'],['s3-marks-1','刻印二','marks']];
   var needsMask=spec[2]==='mask'&&(!values.c20||!seasonOptions.s3.mask);
   if(needsMask){
    fields=fields.slice(0,1);
    var hint=document.createElement('p');hint.textContent=seasonOptions.s3.marks.some(Boolean)
     ?'选好面具后恢复已保存的刻印。':'选好面具后可设置刻印。';panel.appendChild(hint)
   }
   fields.forEach(function(f){
    var items=rule.catalog[f[2]];
    var column=document.createElement('div');column.className='s3-target-slot';
    column.appendChild(field(f[0],f[1],items.map(function(i){return i[1]}),f[1],items.map(function(i){return i[0]})));
    if(f[2]==='mask'&&needsMask){row.appendChild(column);return}
    var label=f[1]+'判定标准';
    var standard=f[2]==='mask'?powerStandard('mask',label,label):
     field('s3-'+f[2]+'-strict-'+f[0].slice(-1),label,targetStandards,label,[false,true]);
    standard.classList.add('s3-slot-standard');column.appendChild(standard);row.appendChild(column)
   })
  })
 }else if(rule.targets.indexOf('desire')>=0){
  var rows=$('season-rows'),cards=rule.catalog.cards,types=rule.catalog.types;
  var named=seasonOptions.desireCards,attributes=seasonOptions.desireTypes;
  var eligible=Object.keys(cards).filter(function(name){return !attributes.length||attributes.indexOf(cards[name])>=0});
  function toggle(list,value){return list.indexOf(value)>=0?list.filter(function(v){return v!==value}):list.concat(value)}
  var typeHint=named.length?'随卡牌 · '+cards[named[0]]:'不指定';
  rows.appendChild(field('desire-type','欲望属性',types,null,types,{value:attributes,empty:typeHint,change:function(type){
   seasonOptions.desireTypes=toggle(attributes,type);
   seasonOptions.desireCards=named.filter(function(name){return seasonOptions.desireTypes.indexOf(cards[name])>=0});
   if(seasonOptions.desireCards.length!==1)delete seasonOptions.desireInheritance
  }}));
  rows.appendChild(field('desire-card','欲望卡名称',['任意卡牌'].concat(eligible),null,[''].concat(eligible),{value:named[0]||'',change:function(name){
   seasonOptions.desireCards=name?[name]:[];
   if(seasonOptions.desireCards.length!==1)delete seasonOptions.desireInheritance
  }}));
  if(named.length===1){
   var label=document.createElement('label'),input=document.createElement('input'),text=document.createElement('span');
   label.className='check';input.type='checkbox';input.id='desire-inheritance';input.checked=Boolean(seasonOptions.desireInheritance);
   text.textContent='刷继承组合';label.appendChild(input);label.appendChild(text);rows.appendChild(label);
   input.addEventListener('change',function(){
    if(input.checked){var base=cards[named[0]];seasonOptions.desireInheritance=[base,base]}
    else delete seasonOptions.desireInheritance;
    renderPowers()
   });
   if(input.checked){
    var firstLabel=document.createElement('label'),first=document.createElement('input'),firstText=document.createElement('span');
    firstLabel.className='check';first.type='checkbox';first.id='desire-base-first';first.checked=seasonOptions.desireBaseFirst!==false;
    firstText.textContent='先拿指定欲望卡';firstLabel.appendChild(first);firstLabel.appendChild(firstText);rows.appendChild(firstLabel);
    first.addEventListener('change',function(){seasonOptions.desireBaseFirst=first.checked;markChanged()});
    seasonOptions.desireInheritance.forEach(function(value,index){
     rows.appendChild(field('desire-donor-'+index,'继承属性 '+(index+1),types,null,types,{value:value,change:function(kind){
      seasonOptions.desireInheritance[index]=kind
     }}))
    })
   }
  }
 }else{
  var indices=rule.indices.filter(function(i){
   return (rule.legacyOnly||[]).indexOf(i)===-1&&typeof specs[20].options[i]==='string'
  });
  var labels=indices.map(function(i){return specs[20].options[i].replace('记忆:效果依照预设构筑','').replace(':','：')});
  var memoryRow=document.createElement('div');memoryRow.className='affix-line';
  memoryRow.appendChild(field('memory-target','卡牌记忆',labels,null,indices,{
   value:values.c20?seasonOptions.memory:null,empty:'选择记忆',change:function(index){
    seasonOptions.memory=index;values.c21=String(index);
    setSeasonTarget('memory',true)
   }
  }));
  if(values.c20){
   var clearMemory=document.createElement('button');
   clearMemory.className='btn';clearMemory.type='button';clearMemory.textContent='清除目标';
   clearMemory.onclick=function(){setSeasonTarget('memory',false);renderPowers();$('memory-target').focus()};
   memoryRow.appendChild(clearMemory)
  }
  $('season-rows').appendChild(memoryRow);
  if(values.c20)$('season-rows').appendChild(powerStandard('memory','判定标准','卡牌记忆判定标准'));
 }
 updateRows()
}
var editingEquipment=null,equipmentFilter='神话';
function equipmentCatalog(slot){return specs[equipmentFields[slot].index].equipment}
function equipmentItem(slot,id){return equipmentCatalog(slot).items.find(function(item){return item.id===id})}
function equipmentName(slot,id){return equipmentItem(slot,id).name}
function refreshEquipmentSummaries(){
 Object.keys(equipmentFields).forEach(function(slot){
  var button=$(equipmentFields[slot].target),items=equipmentChoices[slot].map(function(id){
   return {...equipmentItem(slot,id),slot}
  });
  button.replaceChildren(items.length?art.equipment(slot,items[0]):'选择装备');
  if(items.length>1){
   const count=document.createElement('small');count.className='equipment-alternatives';
   count.textContent='另 '+(items.length-1)+' 件';button.append(count);
  }
  button.title=items.map(function(item){return item.name}).join(' → ');
  button.setAttribute('aria-label','选择'+equipmentFields[slot].title+(items.length?'，当前 '+button.title:''));
 })
}
function saveEquipment(){
 var spec=equipmentFields[editingEquipment],catalog=equipmentCatalog(editingEquipment),chosen=equipmentChoices[editingEquipment];
 values[spec.enable]=chosen.length>0;$(spec.enable).checked=values[spec.enable];
 if(chosen.length){values[spec.target]=String(catalog.indices.findIndex(function(ids){return ids.length===1&&ids[0]===chosen[0]}))}
 refreshEquipmentSummaries();updateRows();renderEquipment()
}
function openEquipment(slot){
 closePicker();editingEquipment=slot;var catalog=equipmentCatalog(slot),chosen=equipmentChoices[slot];
 equipmentFilter=chosen.length?catalog.items.find(function(item){return item.id===chosen[0]}).rarity:'神话';
 if(!catalog.items.some(function(item){return item.rarity===equipmentFilter}))equipmentFilter=catalog.items[0].rarity;
 $('equipment-title').textContent='选择'+equipmentFields[slot].title;$('equipment-editor').hidden=false;$('equipment-available').scrollTop=0;renderEquipment();$('equipment-close').focus()
}
function closeEquipment(){if($('equipment-editor').hidden)return;var slot=editingEquipment;$('equipment-editor').hidden=true;editingEquipment=null;if(slot)$(equipmentFields[slot].target).focus()}
function renderEquipment(){
 var focused=document.activeElement,list=$('equipment-available'),scroll=list.scrollTop;
 var slot=editingEquipment,catalog=equipmentCatalog(slot),chosen=equipmentChoices[slot];clear($('equipment-filters'));clear($('equipment-available'));clear($('equipment-priority'));
 ['神话','传说','稀有','待采集核对'].forEach(function(rarity){
  if(!catalog.items.some(function(item){return item.rarity===rarity}))return;
  var button=document.createElement('button');button.type='button';button.className='btn';button.textContent=rarity;button.dataset.rarity=rarity;button.setAttribute('aria-pressed',String(equipmentFilter===rarity));button.addEventListener('click',function(){if(editingEquipment!==slot)return;equipmentFilter=rarity;renderEquipment()});$('equipment-filters').appendChild(button)
 });
 $('equipment-count').textContent='已选 '+chosen.length+' / 3';$('equipment-limit').textContent=chosen.length===3?'已达上限，可先移除再选择':'';
 catalog.items.filter(function(item){return item.rarity===equipmentFilter}).forEach(function(item){
  var button=document.createElement('button'),selected=chosen.indexOf(item.id)!==-1;button.type='button';button.className='equipment-option';button.dataset.equipmentId=item.id;button.setAttribute('role','checkbox');button.setAttribute('aria-checked',String(selected));var indicator=document.createElement('span');indicator.className='option-marker';indicator.setAttribute('aria-hidden','true');button.append(indicator,art.equipment(slot,item));button.disabled=!selected&&chosen.length>=3;
  button.addEventListener('click',function(){if(editingEquipment!==slot)return;var index=chosen.indexOf(item.id);if(index!==-1)chosen.splice(index,1);else if(chosen.length<3)chosen.push(item.id);else return;saveEquipment()});$('equipment-available').appendChild(button)
 });
 if(!chosen.length){var empty=document.createElement('p');empty.textContent='尚未选择装备';$('equipment-priority').appendChild(empty)}
 chosen.forEach(function(id,index){
  var row=document.createElement('div');row.className='equipment-order';row.dataset.chosenId=id;var label=document.createElement('span');label.textContent=(index+1)+'. ';label.appendChild(art.equipment(slot,equipmentItem(slot,id)));row.appendChild(label);
  [['↑','上移',-1],['↓','下移',1],['×','移除',0]].forEach(function(action){var button=document.createElement('button');button.type='button';button.className='btn';button.textContent=action[0];button.dataset.move=String(action[2]);button.setAttribute('aria-label',equipmentName(slot,id)+action[1]);button.disabled=action[2]===-1&&index===0||action[2]===1&&index===chosen.length-1;button.addEventListener('click',function(){if(editingEquipment!==slot)return;if(action[2]===0)chosen.splice(index,1);else{chosen.splice(index,1);chosen.splice(index+action[2],0,id)}saveEquipment()});row.appendChild(button)});$('equipment-priority').appendChild(row)
 })
 if(focused.dataset.rarity){
  $('equipment-filters').querySelector('[aria-pressed="true"]')?.focus();
 }else{
  list.scrollTop=scroll;
  if(focused.dataset.equipmentId){
   list.querySelector('[data-equipment-id="'+CSS.escape(focused.dataset.equipmentId)+'"]')?.focus({preventScroll:true});
  }else if(focused.dataset.move){
   const id=focused.closest('[data-chosen-id]')?.dataset.chosenId;
   const row=$('equipment-priority').querySelector('[data-chosen-id="'+CSS.escape(id)+'"]');
   (row?.querySelector('[data-move="'+focused.dataset.move+'"]:not(:disabled)')||
    row?.querySelector('[data-move="0"]')||$('equipment-close')).focus();
  }
 }
}
$('equipment-close').addEventListener('click',closeEquipment);
$('equipment-editor').addEventListener('keydown',function(event){if(event.key==='Escape'){event.preventDefault();closeEquipment()}else if(event.key==='Tab'){var buttons=Array.from(this.querySelectorAll('button:not(:disabled)')),index=buttons.indexOf(document.activeElement);event.preventDefault();buttons[(index+(event.shiftKey?-1:1)+buttons.length)%buttons.length].focus()}});
refreshEquipmentSummaries();

function eventOutcomeText(line){
 var phase=/^失败：/.test(line)?'失败':'执行';
 if(/^(执行|失败)：(?:改变本局参数|改变场景状态标记|场景状态变化)/.test(line))return phase+'：后续效果待核实';
 if(/^(执行|失败)：EFF_/.test(line))return phase+'：战斗效果待核实';
 var text=line.split('；').filter(function(part){return !/^(?:opt[0-9]+=|值类型 |对象 |参数 )/.test(part)}).join('；').replace(/：(?:dbid|ea|p|base|pid|scs)_[A-Za-z0-9_-]+/g,'（具体内容待核实）');
 if(/；opt[0-9]+=/.test(line)&&/重新闪光/.test(text))text+='（具体类别待核实）';
 return text
}
function eventEquipmentName(name){return (eventCatalog.equipmentLabels||{})[name]||name}
function eventOptionDetails(option){
 var lines=option.outcomes.map(eventOutcomeText);
 if((option.equipmentNames||[]).length)lines.push('装备线路：'+option.equipmentNames.map(eventEquipmentName).join('、')+'（可能包含后续分支）');
 (option.conditions||[]).forEach(function(condition){
  var hints=(condition['额外选择门槛']||[]).filter(function(text){return !/^(?:AND|OR)：/.test(text)&&!/(?:link@|原条件表达式|运行时|参数=|[a-z]+_[a-z0-9_])/.test(text)});
  if(hints.length)lines.push(((option.conditions||[]).length>1?'可选条件之一：':'条件：')+hints.join('；'))
 });
 return Array.from(new Set(lines)).join('\n')||'具体奖励说明待核实'
}
function eventRoute(){
 if(typeof values==='undefined'||!values||typeof boot==='undefined'||!boot||!Array.isArray(boot.maps)||typeof seasonAttribute!=='function')return null;
 var map=boot.maps[Number(values.c40)-1];
 var season=seasonAttribute().season;
 if(active===1){
  if(map)season=map.season?map.element:Number(values.c42);
  else if(Number(values.c40)===10&&!seasonOptions.useRememberedAttribute)season=Number(values.c42);
  else return null;
 }
 var rule=(boot.seasonRegistry||{})[season],labels=(boot.eventSeasonRoutes||{})[season]||[rule?rule.label:null,null];
 return {map:active===1&&map?map.name:null,category:labels[0],sidePack:labels[1]}
}
function eventOnRoute(event,route){
 if(event.category==='通用')return true;
 if(route.map&&event.category===route.map)return true;
 if(event.category!==route.category)return false;
 if(!route.map||event.map===route.map)return true;
 // 赛季属性可带入次元隧道和竞技场，主地图事件仍按地图区分。
 return !!route.sidePack&&event.id.indexOf(route.sidePack)===0
}
function renderEvents(){
 clear($('event-fields'));
 var route=eventRoute();
 var candidates=route?eventCatalog.chains.filter(function(e){return eventOnRoute(e,route)}):eventCatalog.chains;
 var hasEquipment=function(e){return (e.equipmentNames||[]).length>0};
 var categories=['全部分类'];
 if(candidates.some(hasEquipment))categories.push('特定装备事件');
 categories=categories.concat(eventCatalog.categories.filter(function(category){return candidates.some(function(e){return e.category===category})}));
 if(categories.indexOf(eventCategory)<0)eventCategory='全部分类';
 var roots=candidates.filter(function(e){return eventCategory==='全部分类'||(eventCategory==='特定装备事件'?hasEquipment(e):e.category===eventCategory)});
 if(!eventRoot||!roots.some(function(e){return e.id===eventRoot}))eventRoot=roots.length?roots[0].id:null;
 $('event-fields').appendChild(field('event-category','分类',categories,'选择事件分类',categories));
 if(!roots.length){$('event-note').textContent='暂无可选事件';clear($('event-available'));clear($('event-priority'));$('event-auto').disabled=true;return}
 $('event-fields').appendChild(field('event-name','事件',roots.map(function(e){return (e.displayName||e.name)+(e.map==='系统与共享事件'?'':' · '+e.map)+(eventCategory==='特定装备事件'?' · '+e.equipmentNames.map(eventEquipmentName).join(' / '):'')}),'选择起始事件',roots.map(function(e){return e.id})));
 var root=roots.find(function(e){return e.id===eventRoot});
 if(!eventEntry||!root.stages.some(function(e){return e.id===eventEntry}))eventEntry=root.stages[0].id;
 if(root.stages.length>1){var stage=field('event-stage','阶段',root.stages.map(function(e){return e.label}),'选择事件阶段',root.stages.map(function(e){return e.id}));stage.classList.add('wide');$('event-fields').appendChild(stage)}
 var entry=eventCatalog.events.find(function(e){return e.id===eventEntry}),chosen=eventPreferences[eventEntry]||[];
 var coverage=boot.eventCoverage,
     status=coverage&&coverage[entry.id],note;
 if(status==='options')note='此阶段已有选项录入。';
 else if(entry.covered)note='已有识别记录。';
 else if(status==='title')note='事件标题已录入，此阶段选项待核。';
 else note='此阶段尚待采集，选择会先保存。';
 $('event-note').textContent=(route?'':'地图未确定，显示全部事件。')+note+'各阶段独立排序；未出现或不可选时依次尝试，其余自动选择。';
 clear($('event-available'));clear($('event-priority'));$('event-auto').disabled=!chosen.length;
 entry.options.forEach(function(option){
  var button=document.createElement('button'),selected=chosen.indexOf(option.id)!==-1;
  button.type='button';button.className='equipment-option';button.dataset.eventOption=option.id;button.setAttribute('role','checkbox');button.setAttribute('aria-checked',String(selected));button.textContent=(selected?'☑  ':'☐  ')+option.text;
  const item=document.createElement('div'),detail=document.createElement('p'),marker=document.createElement('span');
  item.className='event-option';detail.className='event-outcomes';marker.className='option-marker';
  marker.setAttribute('aria-hidden','true');button.textContent='';button.append(marker,option.text);
  detail.id='event-detail-'+option.id;detail.textContent=eventOptionDetails(option);
  button.setAttribute('aria-describedby',detail.id);
  button.addEventListener('click',function(){
   var next=chosen.slice(),index=next.indexOf(option.id);
   if(index<0)next.push(option.id);else next.splice(index,1);
   saveEvent(next);
   $('event-available').querySelector('[data-event-option="'+CSS.escape(option.id)+'"]')?.focus();
  });
  item.append(button,detail);$('event-available').appendChild(item)
 });
 if(!chosen.length){var empty=document.createElement('p');empty.textContent='自动选择：目标装备优先，其次按奖励优先级。';$('event-priority').appendChild(empty)}
 chosen.forEach(function(id,index){var option=entry.options.find(function(o){return o.id===id}),row=document.createElement('div'),label=document.createElement('span');row.className='equipment-order event-choice';row.dataset.eventChosen=id;label.textContent=(index+1)+'. '+option.text;row.appendChild(label);
  [['↑','上移',-1],['↓','下移',1],['×','移除',0]].forEach(function(action){var button=document.createElement('button');button.type='button';button.className='btn';button.textContent=action[0];button.dataset.move=String(action[2]);button.setAttribute('aria-label',option.text+action[1]);button.disabled=action[2]===-1&&index===0||action[2]===1&&index===chosen.length-1;button.addEventListener('click',function(){var next=chosen.slice();next.splice(index,1);if(action[2])next.splice(index+action[2],0,id);saveEvent(next);
   const updated=$('event-priority').querySelector('[data-event-chosen="'+CSS.escape(id)+'"]');
   (updated?.querySelector('[data-move="'+action[2]+'"]:not(:disabled)')||
    updated?.querySelector('[data-move="0"]')||
    $('event-available').querySelector('[data-event-option="'+CSS.escape(id)+'"]'))?.focus();
  });row.appendChild(button)});$('event-priority').appendChild(row)
 })
}
function saveEvent(chosen){if(chosen.length)eventPreferences[eventEntry]=chosen;else delete eventPreferences[eventEntry];markChanged();renderEvents()}
$('event-auto').addEventListener('click',function(){
 saveEvent([]);
 $('event-available').querySelector('button')?.focus();
});
var eventRewardLabels={copy:'复制',flash:'闪光',reflash:'重新闪光',remove:'删卡',credits:'信用点'};
function renderEventRewards(){
 clear($('event-rewards'));$('event-reward-summary').textContent=eventRewardPriority.map(function(k){return eventRewardLabels[k]}).join(' › ');
 $('event-policy-summary').textContent=(eventCombat?'优先战斗 · ':'')+
  eventRewardLabels[eventRewardPriority[0]]+'优先';
 eventRewardPriority.forEach(function(kind,index){var row=document.createElement('div'),label=document.createElement('span');row.className='equipment-order';label.textContent=(index+1)+'. '+eventRewardLabels[kind];row.appendChild(label);
  [[-1,'↑','上移'],[1,'↓','下移']].forEach(function(move){var button=document.createElement('button');button.type='button';button.className='btn';button.textContent=move[1];button.setAttribute('aria-label',eventRewardLabels[kind]+move[2]);button.dataset.reward=kind;button.disabled=index+move[0]<0||index+move[0]>=eventRewardPriority.length;button.addEventListener('click',function(){var other=index+move[0];eventRewardPriority[index]=eventRewardPriority[other];eventRewardPriority[other]=kind;markChanged();renderEventRewards();
   $('event-rewards').querySelector('[data-reward="'+kind+'"]:not(:disabled)')?.focus();
  });row.appendChild(button)});$('event-rewards').appendChild(row)
 })
}
$('event-reward-toggle').addEventListener('click',function(){$('event-rewards').hidden=!$('event-rewards').hidden;this.setAttribute('aria-expanded',String(!$('event-rewards').hidden))});
const eventResetDialog=$('event-reset-dialog');
$('event-reset').addEventListener('click',function(){
 eventResetDialog.returnValue='';
 eventResetDialog.showModal();
});
eventResetDialog.addEventListener('close',function(){
 if(eventResetDialog.returnValue!=='reset')return;
 eventPreferences={};eventRewardPriority=(boot.eventRewardDefault||['copy','remove','credits','flash','reflash']).slice();
 eventCombat=false;$('event-combat').checked=false;
 markChanged();renderEventRewards();renderEvents();
});
renderEventRewards();
$('event-combat').checked=eventCombat;$('event-combat').addEventListener('change',function(){eventCombat=this.checked;markChanged();renderEventRewards()});
renderEvents();

function updateRows(){markChanged();document.querySelectorAll('[data-enable]').forEach(function(row){var on=values[row.dataset.enable]===true;row.classList.toggle('disabled',!on);if(row.classList.contains('s3-target-row'))row.parentElement.classList.toggle('is-disabled',!on);row.querySelectorAll('[data-select]').forEach(function(s){s.disabled=!on})});if(neutralGoalPanel)neutralGoalPanel.hidden=!values.c3}
var extraLabel=document.createElement('label'),extraInput=document.createElement('input'),extraText=document.createElement('span');extraLabel.className='check';extraInput.type='checkbox';extraInput.id='claim-extra-rewards';extraInput.checked=runOptions.claimExtraRewards;extraText.textContent='使用已有验证卡领奖';extraInput.addEventListener('change',function(){runOptions.claimExtraRewards=this.checked;markChanged()});extraLabel.appendChild(extraInput);extraLabel.appendChild(extraText);$('reward-checks').appendChild(extraLabel);
// Keep both fields in DS1. Loading an old disabled limit must not reactivate
// its remembered amount or rewrite it when the player edits another setting.
function shopCreditField(id,key,label){
 var limitKey=key+'Limit',minimumKey=key+'Minimum',edited=false;
 var field=document.createElement('div'),caption=document.createElement('label'),minimum=document.createElement('input');
 field.className='field';minimum.className='select';minimum.id=id+'-minimum';
 caption.htmlFor=minimum.id;caption.textContent=label+'最低信用点';
 minimum.type='number';minimum.inputMode='numeric';minimum.min='0';minimum.step='1';
 minimum.placeholder='不限';minimum.value=runOptions[limitKey]&&runOptions[minimumKey]?runOptions[minimumKey]:'';
 field.append(caption,minimum);$('shop-fields').appendChild(field);
 function readMinimum(showEditor){
  if(!edited)return true;
  minimum.setCustomValidity('');
  var amount=Number(minimum.value);
  if(!minimum.validity.valid||!Number.isSafeInteger(amount)||amount<0){
   minimum.setCustomValidity('请输入非负整数信用点');
   reportInvalidInput(showEditor,'preferences',minimum);
   return false
  }
  runOptions[limitKey]=amount>0;
  runOptions[minimumKey]=amount;
  return true
 }
 minimum.addEventListener('input',function(){edited=true;readMinimum();markChanged()});
 minimum.addEventListener('blur',function(){if(minimum.validity.valid&&minimum.valueAsNumber===0)minimum.value=''});
 return readMinimum
}
var readRefreshCreditMinimum=shopCreditField('shop-refresh','shopRefresh','付费刷新');
var readRemovalCreditMinimum=shopCreditField('shop-removal','shopRemoval','删卡');
var removalLabel=document.createElement('label'),removalInput=document.createElement('input'),removalText=document.createElement('span');removalLabel.className='check';removalInput.type='checkbox';removalInput.id='skip-removal-when-no-preset';removalInput.checked=runOptions.skipRemovalWhenNoPreset;removalText.textContent='没有可删的预设卡时，本轮不再删卡';removalInput.addEventListener('change',function(){runOptions.skipRemovalWhenNoPreset=this.checked;markChanged()});removalLabel.appendChild(removalInput);removalLabel.appendChild(removalText);$('removal-checks').appendChild(removalLabel);
var repeatLabel=document.createElement('label'),repeatInput=document.createElement('input'),repeatText=document.createElement('span');repeatLabel.className='check';repeatInput.type='checkbox';repeatInput.id='continue-after-qualified';repeatInput.checked=runOptions.continueAfterQualified;repeatText.textContent='达标留档后继续下一轮';repeatInput.addEventListener('change',function(){runOptions.continueAfterQualified=this.checked;markChanged()});repeatLabel.appendChild(repeatInput);repeatLabel.appendChild(repeatText);$('reward-checks').appendChild(repeatLabel);
var saveClearedLabel=document.createElement('label'),saveClearedInput=document.createElement('input'),saveClearedText=document.createElement('span');
saveClearedLabel.className='check';
saveClearedInput.type='checkbox';
saveClearedInput.id='save-cleared-run';
saveClearedInput.checked=runOptions.saveClearedRuns===true;
saveClearedInput.addEventListener('change',function(){runOptions.saveClearedRuns=this.checked;markChanged()});
saveClearedText.textContent='通关未达标也保存';
saveClearedLabel.appendChild(saveClearedInput);
saveClearedLabel.appendChild(saveClearedText);
$('storage-checks').appendChild(saveClearedLabel);
var meditationToggle=$('safe-meditation'),meditationMinimum=$('meditation-minimum');
meditationToggle.checked=runOptions.safeMeditation===true;
meditationMinimum.value=runOptions.meditationMinimum||0;
function syncMeditation(){
 meditationMinimum.disabled=!meditationToggle.checked;
 meditationMinimum.closest('.field').hidden=!meditationToggle.checked
}
syncMeditation();
function readMeditationMinimum(){
 var value=Number(meditationMinimum.value);
 if(meditationMinimum.value===''||!meditationMinimum.checkValidity()||!Number.isSafeInteger(value))return false;
 runOptions.meditationMinimum=value;return true
}
meditationToggle.addEventListener('change',function(){
 runOptions.safeMeditation=this.checked;syncMeditation();markChanged()
});
meditationMinimum.addEventListener('input',function(){readMeditationMinimum();markChanged()});
$('recovery-fields').appendChild(field('c27','精神治疗',['不治疗','金币治疗'],'精神治疗',[0,2]));
$('c27').setAttribute('aria-describedby','treatment-note');
function positionPicker(source){var rect=source.getBoundingClientRect(),box=document.querySelector('.picker-box'),w=window.innerWidth,h=window.innerHeight,width=Math.min(Math.max(rect.width,230),w-24),below=h-rect.bottom-12,above=rect.top-12,height=Math.min(280,Math.max(below,above));box.style.width=width+'px';box.style.maxHeight=height+'px';box.style.left=Math.max(12,Math.min(rect.left,w-width-12))+'px';box.style.top=below>=above?(rect.bottom+4)+'px':'auto';box.style.bottom=below>=above?'auto':(h-rect.top+4)+'px'}

window.addEventListener('resize',closePicker);document.querySelector('.content').addEventListener('scroll',closePicker);
function displayError(message){
 $('error').hidden=false;
 $('error').textContent=String(message);
}
function settingsSnapshot(){
 memory[active]=values.c23;
 return {version:1,values:values,modeChoices:memory,equipmentChoices:equipmentChoices,seasonOptions:seasonOptions,eventPreferences:eventPreferences,eventPreferencesVersion:2,eventCombat:eventCombat,runOptions:runOptions,eventRewardPriority:eventRewardPriority};
}
function renderGoalSummary(){
 var list=$('goal-summary'),rule=boot.seasonRegistry[seasonAttribute().season]||{targets:[]},s3=seasonOptions.s3;
 clear(list);clear($('goal-overflow'));
 var neutral=runOptions.openingEvent==='neutral-card',hint=$('opening-hint');
 $('opening-preview').textContent=$('opening-event')?.textContent||'按原策略';
 hint.hidden=!neutral;
 if(neutral)hint.textContent=openingSummary();
 var rows=[];
 function markNames(marks,catalog){
  var counts=new Map();
  marks.forEach(function(name){if(name)counts.set(name,(counts.get(name)||0)+1)});
  return Array.from(counts,function(pair){return (catalog?(catalog.find(function(i){return i[0]===pair[0]})||[null,pair[0]])[1]:pair[0])+(pair[1]>1?' ×'+pair[1]:'')}).join(' / ')
 }
 function add(required,label){
  var li=document.createElement('li'),tag=document.createElement('span'),text=document.createElement('b');
  tag.textContent=required?'必达':'优先';tag.className=required?'goal-required':'goal-preferred';
  text.append(label);li.append(tag,text);rows.push({required:required,element:li});
 }
 function addS3Marks(key,label,catalog){
  [true,false].forEach(function(required){
   var names=s3[key].filter(function(name,index){return name&&s3Value('s3-'+key+'-strict-'+index)===required});
   if(names.length)add(required,label+markNames(names,catalog))
  })
 }
 Object.keys(equipmentFields).forEach(function(slot){var f=equipmentFields[slot];if(values[f.enable]&&equipmentChoices[slot].length)add(Number(values[f.required])===1,art.equipmentSummary(equipmentChoices[slot].map(function(id){
  return {...equipmentItem(slot,id),slot};
 }), ' / '))});
 if(values.c3){
  add(Number(values.c4)===1,primaryNeutralCard()+' × '+(Number(values.c6)+1));
  neutralRows().forEach(function(row){add(row.required,row.name+' × '+row.count)})
 }
 if(rule.targets.indexOf('engraving')>=0&&values.c17)addS3Marks('gear','装备刻印：');
 if(rule.targets.indexOf('mask')>=0){
  if(values.c20&&s3.mask){
   add(seasonOptions.maskStrict,(rule.catalog.mask.find(function(i){return i[0]===s3.mask})||[null,s3.mask])[1]);
   addS3Marks('marks','面具刻印：',rule.catalog.marks)
  }else if(!s3.mask&&s3.marks.some(Boolean)){
   var draft=document.createElement('li');draft.textContent='未选择面具，已保存的刻印暂未生效';list.appendChild(draft)
  }
 }
 if(rule.targets.indexOf('memory')>=0&&values.c20)add(Number(values.c19)===1,specs[20].options[Number(values.c21)].replace('记忆:效果依照预设构筑','').replace('，兼容旧设置',''));
 if(rule.targets.indexOf('desire')>=0){
  var base=seasonOptions.desireCards[0];
  if(base&&seasonOptions.desireInheritance)add(false,base+' · '+markNames([rule.catalog.cards[base]].concat(seasonOptions.desireInheritance)));
  else if(base)add(false,'欲望卡 · '+base);
  else if(seasonOptions.desireTypes.length)add(false,'欲望卡 · 仅筛属性 · '+seasonOptions.desireTypes.join('／'));
  else {var unset=document.createElement('li');unset.textContent='欲望卡 · 不指定';list.appendChild(unset)}
 }
 rows.sort(function(a,b){return Number(b.required)-Number(a.required)});
 const visible=rows.slice(0,4),overflow=rows.slice(4);
 list.prepend(...visible.map(function(row){return row.element}));
 $('goal-more').hidden=!overflow.length;
 if(overflow.length){
  $('goal-overflow').append(...overflow.map(function(row){return row.element}));
 }
 if(!list.children.length){var empty=document.createElement('li');empty.textContent='未启用刷取目标';list.appendChild(empty)}
}
function settingsContext(){
 return window.parent!==window?window.parent.sugarSettingsContext?.():null;
}
function refreshSettingsSummary(){
 var context=settingsContext(),plan=planSnapshot===JSON.stringify(settingsSnapshot())?savedPlan:null;
 $('formation-context').textContent=context?.active?'下次刷取 · 培养角色':'培养角色';
 $('goal-heading-title').textContent=context?.active?'下次刷取目标':'刷取目标';
 art.renderAvatar($('target-avatar'),runOptions.autoCharacter);
 $('target-character').textContent=(context?.active?'下次刷取 · ':'')+
  $('formation-settings-name').textContent;
 const map=active===1?boot.maps[Number(values.c40)-1]?.name:null;
 const destination=plan?.plan?planTitle(plan.plan):
  [seasonAttribute().name,map].filter(Boolean).join(' · ');
 $('entry-destination').textContent=destination;
 $('target-route').textContent=destination||(active===0?'赛季地图':'卡厄思');
 const goals=plan?.goals.filter(function(row){return row.total>0&&!row.unavailable});
 const required=goals?.filter(function(row){return row.required}).length;
 $('target-count').textContent=!goals?'目标待核实':!goals.length?'未启用刷取目标':
  '必达 '+required+' 项 · 优先 '+(goals.length-required)+' 项';
 var stop=context?.preferences&&plan?plannedStopText(plan,context.preferences):'';
 document.querySelectorAll('[data-stop-summary]').forEach(function(el){el.textContent=stop||'待核实'});
}
async function refreshSavedPlan(snapshot){
 try {
  var view=await invoke('settings_action',{action:'preview_plan',payload:null});
  if(snapshot===lastSaved){savedPlan=view;planSnapshot=snapshot;refreshSettingsSummary()}
 } catch {
  if(snapshot===lastSaved){savedPlan=null;planSnapshot=snapshot;refreshSettingsSummary()}
 }
}
document.querySelectorAll('[data-open-stop]').forEach(function(button){
 button.addEventListener('click',function(){notifyParent('sugar-open-stop-settings')});
});
window.refreshSugarSettingsContext=refreshSettingsSummary;
function markChanged(){
 renderGoalSummary();
 if(autoSaveReady)refreshSettingsSummary();
 queueAutoSave();
}
var eventQuotas=[['event-remove-goal','eventRemoveGoal'],['event-copy-goal','eventCopyGoal']];
function readEventQuota(row){
 var input=$(row[0]),n=input.valueAsNumber;
 input.setCustomValidity(Number.isSafeInteger(n)&&n>=0?'':'请输入非负整数');
 if(!input.validity.valid)return false;
 runOptions[row[1]]=n;
 return true
}
eventQuotas.forEach(function(row){
 var input=$(row[0]);
 if(!input||input.type!=='number')return;
 input.value=runOptions[row[1]]||0;
 input.addEventListener('input',function(){readEventQuota(row);markChanged()})
});
function reportInvalidInput(showEditor,page,input){
 if(!showEditor)return;
 showEditor();
 showPage(page);
 const details=input.closest('details');
 if(details)details.open=true;
 input.reportValidity();
}
function validateEnabledFields(showEditor){
 if(runOptions.openingEvent==='neutral-card'){
  var card=boot.neutralCardMetadata?.[primaryNeutralCard()];
  if(!values.c3||!card||!['rare','legend'].includes(card.rarity)){
   displayError('请启用中立卡目标，并将第一张设为开局池里的稀有或传说卡。');
   if(showEditor){showEditor();showPage('equipment');$(values.c3?'c5':'c3').focus()}
   return false
  }
 }
 var badQuota=eventQuotas.find(function(row){
  var input=$(row[0]);
  return input&&input.type==='number'&&!input.disabled&&!readEventQuota(row)
 });
 if(badQuota){
  reportInvalidInput(showEditor,'events',$(badQuota[0]));
  return false
 }
 if(runOptions.safeMeditation&&!readMeditationMinimum()){
  reportInvalidInput(showEditor,'preferences',meditationMinimum);
  return false
 }
 return readRefreshCreditMinimum(showEditor)&&readRemovalCreditMinimum(showEditor)
}
function queueAutoSave(){
 if(!autoSaveReady)return;
 window.clearTimeout(saveTimer);
 if(!saveInFlight&&JSON.stringify(settingsSnapshot())!==lastSaved)$('saved-state').textContent='等待自动保存…';
 saveTimer=window.setTimeout(function(){void flushAutoSave()},300);
}
async function writeSettings(snapshot){
 $('save-retry-actions').hidden=true;$('error').hidden=true;$('saved-state').textContent='正在自动保存…';
 try {
  await invoke('settings_action',{action:'save_script',payload:JSON.parse(snapshot)});
  lastSaved=snapshot;
  $('saved-state').textContent='设置已自动保存';
  notifyParent('sugar-settings-changed');
  void refreshSavedPlan(snapshot);
  return true;
 } catch(error){
  displayError(error);$('saved-state').textContent='自动保存失败';$('save-retry-actions').hidden=false;
  return false;
 }
}
async function flushAutoSave(showEditor){
 window.clearTimeout(saveTimer);
 while(autoSaveReady){
  if(saveInFlight){
   if(!await saveInFlight)return false;
   continue;
  }
  $('error').hidden=true;
  if(!validateEnabledFields(showEditor)){
   $('saved-state').textContent='请修正输入，修改尚未保存';
   $('save-retry-actions').hidden=true;
   return false;
  }
  var snapshot=JSON.stringify(settingsSnapshot());
  if(snapshot===lastSaved){
   $('save-retry-actions').hidden=true;
   $('saved-state').textContent='设置已自动保存';
   return true;
  }
  saveInFlight=writeSettings(snapshot).finally(function(){saveInFlight=null});
 }
 return true;
}
$('settings-save-retry').addEventListener('click',function(){void flushAutoSave()});
renderRoute();renderPowers();updateRows();
showPage('start');
lastSaved=JSON.stringify(settingsSnapshot());renderGoalSummary();
autoSaveReady=true;
void refreshSavedPlan(lastSaved);
window.flushSugarSettings=flushAutoSave;
window.hasPendingSugarSettings=()=>!!saveInFlight||JSON.stringify(settingsSnapshot())!==lastSaved;
window.openSugarFormation=()=>{showPage('start');openFormation()};
window.openSugarGoals=()=>{
 showPage('equipment');
 document.querySelector('.nav-tabs [data-page="equipment"]').focus();
};
notifyParent('sugar-settings-ready');
})().catch(function(error){
 document.getElementById('settings-loading').hidden=true;
 var box=document.getElementById('error');box.textContent=String(error);box.hidden=false;
});
