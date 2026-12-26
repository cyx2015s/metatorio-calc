const { withBrowser } = require('./browser-harness.cjs');
const {seed}=require('./mechanic-layout.cjs');
const assert = require('node:assert/strict');

withBrowser({ port: 5220 }, async (browser, url) => {
  const page=await browser.newPage({viewport:{width:1000,height:700},deviceScaleFactor:2});await seed(page,1);await page.goto(url);
  const {original:result,native,shifted,stopped,destroyed,released,stripSizes}=await page.evaluate(async()=>{
   const cytoscape=(await import('/node_modules/.vite/deps/cytoscape.js')).default;
   const {createNetworkPngSnapshot}=await import('/src/lib/mechanics/network-render.ts');
   const {networkPngTiles,networkPngRasterPages}=await import('/src/lib/mechanics/network-export.ts');
   const strip=networkPngRasterPages(10_000_000,2,{x:2047,y:0,width:2,height:2});
   const stripSizes=[...strip].map(({width,height})=>[width,height]);
   const host=document.createElement('div');Object.assign(host.style,{position:'fixed',left:'0',top:'0',width:'350px',height:'250px'});document.body.append(host);
   const icon=document.createElement('canvas');icon.width=icon.height=24;const ic=icon.getContext('2d');ic.fillStyle='#00e000';ic.fillRect(0,0,24,24);const green=icon.toDataURL();ic.fillStyle='#0000ff';ic.fillRect(0,0,24,24);const blue=icon.toDataURL();
   const cy=cytoscape({container:host,pixelRatio:1,layout:{name:'preset'},elements:[
    {data:{id:'parent'}},{data:{id:'a',parent:'parent',label:'节点 alpha\n稀有'},position:{x:-30,y:-10}},
    {data:{id:'b',parent:'parent',label:'节点 beta'},position:{x:160,y:110}},
    {data:{id:'c',label:'屏幕之外'},position:{x:500,y:280}},
    {data:{id:'edge1',source:'a',target:'b',label:'跨分区标签'}},{data:{id:'edge2',source:'b',target:'c',label:'第二条边'}}
   ],style:[{selector:'node',style:{width:42,height:36,label:'data(label)','background-color':'#d22222','font-size':16,'text-wrap':'wrap','text-valign':'bottom','text-margin-y':6}},
   {selector:':parent',style:{'background-opacity':0.1,'background-color':'#999999','border-width':2,padding:20}},
   {selector:'edge',style:{label:'data(label)','curve-style':'bezier','target-arrow-shape':'triangle','font-size':12,width:2}}]});
   cy.getElementById('a').style({'background-image':[green,blue],'background-fit':['contain','none'],'background-width':['auto','35%'],'background-height':['auto','35%'],'background-position-x':['50%','100%'],'background-position-y':['50%','100%']});
   cy.zoom(.5);cy.pan({x:100,y:200});
   await new Promise(resolve=>setTimeout(resolve,200));
   async function paste(canvas,blob,x,y){
     const image=await createImageBitmap(blob);
     try {canvas.getContext('2d').drawImage(image,x,y);} finally {image.close();}
   }
   async function compare(tileWidth,tileHeight){
     const before=JSON.stringify({zoom:cy.zoom(),pan:cy.pan(),positions:cy.nodes().map(n=>n.position())});
     const snapshot=await createNetworkPngSnapshot(cy,'#ffffff',()=>false);
     const full=await snapshot.render({x:0,y:0,width:snapshot.width,height:snapshot.height});
     const reference=document.createElement('canvas');reference.width=snapshot.width;reference.height=snapshot.height;
     await paste(reference,full,0,0);
     const stitched=document.createElement('canvas');stitched.width=snapshot.width;stitched.height=snapshot.height;
     let count=0;for(const tile of networkPngTiles(snapshot.width,snapshot.height,tileWidth,tileHeight)){
      await paste(stitched,await snapshot.render(tile),tile.x,tile.y);count++;
     }
     const expected=reference.getContext('2d').getImageData(0,0,reference.width,reference.height).data;
     const actual=stitched.getContext('2d').getImageData(0,0,stitched.width,stitched.height).data;
     // A single-page export must also agree with Cytoscape's independent
     // full-graph PNG, even with an off-screen node, compound and layered icon.
     let builtinDifferences;
     if (snapshot.width<=2048 && snapshot.height<=512) {
       const builtin=document.createElement('canvas');
       builtin.width=snapshot.width;builtin.height=snapshot.height;
       await paste(builtin,await cy.png({full:true,scale:1,output:'blob-promise',bg:'#ffffff'}),0,0);
       const pixels=builtin.getContext('2d').getImageData(0,0,builtin.width,builtin.height).data;
       builtinDifferences=0;
       for(let i=0;i<pixels.length;i++)if(pixels[i]!==actual[i])builtinDifferences++;
     }
     let differences=0,ink=0,bluePixels=0;for(let i=0;i<actual.length;i++){if(expected[i]!==actual[i])differences++;if(i%4===0){if(actual[i]<240)ink++;if(actual[i]<20&&actual[i+1]<20&&actual[i+2]>220)bluePixels++;}}
     const unchanged=before===JSON.stringify({zoom:cy.zoom(),pan:cy.pan(),positions:cy.nodes().map(n=>n.position())});
     // A missing or disconnected edge could otherwise pass both comparisons.
     const crossed=[2047,2048].filter(x=>x<stitched.width).every(x=>{
       for(let y=0;y<stitched.height;y++)if(actual[4*(y*stitched.width+x)]<240)return true;
       return false;
     });
     snapshot.destroy();
     return {builtinDifferences,differences,count,width:reference.width,height:reference.height,ink,bluePixels,unchanged,crossed};
   }
   const original=await compare(83,61);
   cy.getElementById('c').position({x:3000,y:1100});
   const native=await compare(2048,512);
   const shifted=await compare(729,237);

   // An in-flight encode may finish after the network view was closed.
   const children=document.body.childElementCount;
   let cancelled=false;
   const pending=await createNetworkPngSnapshot(cy,'#ffffff',()=>cancelled);
   const tile={x:7,y:7,width:50,height:60};
   const encode=pending.render(tile);
   cancelled=true;
   const stopped=await encode.then(()=>false,e=>String(e).includes('已取消导出'));
   cancelled=false;
   const late=pending.render(tile);
   pending.destroy();
   pending.destroy();
   const destroyed=await late.then(()=>false,e=>String(e).includes('已取消导出'));
   const released=document.body.childElementCount===children;
   cy.destroy();host.remove();
   return {original,native,shifted,stopped,destroyed,released,stripSizes};
  });
  assert.equal(result.builtinDifferences,0,JSON.stringify(result));
  assert.equal(result.differences,0,JSON.stringify(result));assert.ok(result.ink>100&&result.bluePixels>10);assert.ok(result.count>10);assert.ok(result.unchanged);
  for(const output of [native,shifted]){
    assert.equal(output.differences,0,JSON.stringify(output));
    assert.ok(output.width>2048&&output.height>512&&output.crossed);
    assert.ok(output.ink>result.ink&&output.bluePixels>10&&output.unchanged);
  }
  assert.equal(native.count,Math.ceil(native.width/2048)*Math.ceil(native.height/512));
  assert.equal(native.ink,shifted.ink);
  assert.ok(shifted.count>native.count);
  assert.ok(stopped&&destroyed&&released);
  assert.deepEqual(stripSizes,Array.from({length:4},()=>[2048,1]));
  console.log('Tiled renderer passed:',JSON.stringify({result,native,shifted}));
}).catch(e=>{console.error(e);process.exitCode=1});
