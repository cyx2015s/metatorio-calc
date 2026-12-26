import type {Core, ElementDefinition, SingularElementArgument} from 'cytoscape';
import {networkPngRasterPages,networkPngSize,type NetworkTile} from './network-export';

const nextFrame=()=>new Promise<void>(resolve=>requestAnimationFrame(()=>resolve()));
// 内置 Cytoscape 版本实现了这些 Canvas 渲染器接口，但类型声明中未列出。
type CanvasRenderer={
  getCachedImage(url:string,crossOrigin:string,onLoad:()=>void):HTMLImageElement;
  getCachedZSortedEles():SingularElementArgument[];
  drawElements(context:CanvasRenderingContext2D,elements:SingularElementArgument[]):void;
};
type CanvasCore=Core&{renderer():CanvasRenderer};
/** 独立的渲染快照，导出期间不修改交互视口。 */
export async function createNetworkPngSnapshot(source:Core,background:string,cancelled:()=>boolean){
  const cytoscape=(await import('cytoscape')).default;
  await document.fonts.ready;
  const host=document.createElement('div');
  Object.assign(host.style,{position:'fixed',left:'-100000px',top:'0',width:'256px',height:'256px',visibility:'hidden',pointerEvents:'none'});
  document.body.append(host);
  let graph:CanvasCore|undefined;
  let disposed=false;
  const check=()=>{if(disposed||cancelled())throw new Error('已取消导出');};
  try {
    check();
    // 元素 JSON 不含旁路样式；拷贝计算后样式以保留品质/地点徽标图层及当前字体和显示缩放。
    const elements=source.elements().map(ele=>({...ele.json(),style:ele.style()} as ElementDefinition));
    graph=cytoscape({container:host,elements,style:source.json().style,layout:{name:'preset'},
      zoom:1,minZoom:1,maxZoom:1,pixelRatio:1,textureOnViewport:false,hideEdgesOnViewport:false,motionBlur:false}) as CanvasCore;
    // 屏幕外节点会被裁剪且不会触发 :backgrounding；显式预热快照渲染器的图片缓存（含全部徽标层）。
    const renderer=graph.renderer();
    const urls=new Set<string>();
    graph.nodes().forEach(node=>{
      const style=(node as unknown as {pstyle(name:string):{value:(string|null)[]}}).pstyle('background-image');
      for(const url of style.value)if(url&&url!=='none')urls.add(url);
    });
    await Promise.all([...urls].map(async url=>{
      await renderer.getCachedImage(url,'anonymous',()=>{}).decode();check();
    }));
    graph.forceRender();await nextFrame();check();
    const bounds=graph.elements().boundingBox(),size=networkPngSize(bounds.w,bounds.h);
    // 和 Cytoscape 的整图 PNG 一样按 z 序直接绘制。renderTo 走交互视口，
    // 可在异步编码期间改用分层纹理，令同一分区两次渲染的像素不同。
    const layers=renderer.getCachedZSortedEles().map(element=>({element,box:element.boundingBox()}));
    const canvas=document.createElement('canvas');
    const ctx=canvas.getContext('2d',{willReadFrequently:true});if(!ctx)throw new Error('无法创建 PNG 分区画布');
    const raster = (page:NetworkTile) => {
      const bleed=page.width===size.width&&page.height===size.height?0:4;
      canvas.width=page.width+bleed*2;canvas.height=page.height+bleed*2;
      const left=bounds.x1+page.x-bleed,top=bounds.y1+page.y-bleed;
      const right=left+canvas.width,bottom=top+canvas.height;
      const visible:SingularElementArgument[]=[];
      for(const {element,box} of layers){
        if(box.x2>=left&&box.x1<=right&&box.y2>=top&&box.y1<=bottom)visible.push(element);
      }
      ctx.translate(-left,-top);
      graph!.renderer().drawElements(ctx,visible);
      ctx.setTransform(1,0,0,1,0,0);ctx.globalCompositeOperation='destination-over';ctx.fillStyle=background;ctx.fillRect(0,0,canvas.width,canvas.height);
      return ctx.getImageData(bleed,bleed,page.width,page.height);
    };
    let cached:{x:number;y:number;pixels:ImageData}|undefined;
    return {...size,
      async render(tile:NetworkTile):Promise<Blob>{
        let output:HTMLCanvasElement|undefined;
        try {
          for(const page of networkPngRasterPages(size.width,size.height,tile)){
            check();
            if(cached && (cached.x!==page.x || cached.y!==page.y))cached=undefined;
            const pixels=cached?.pixels ?? raster(page);
            // 整页请求直接复用绘制画布。跨页或局部请求最多缓存一页，
            // putImageData 会按输出画布裁去区域外的像素。
            if(!output){
              const direct=page.x===tile.x && page.y===tile.y && page.width===tile.width && page.height===tile.height;
              output=direct?canvas:document.createElement('canvas');
              output.width=tile.width;output.height=tile.height;
            }
            if(output===canvas)cached=undefined;
            else cached??={x:page.x,y:page.y,pixels};
            const target=output.getContext('2d');if(!target)throw new Error('无法创建 PNG 分区画布');
            target.putImageData(pixels,page.x-tile.x,page.y-tile.y);
          }
          if(!output)throw new Error('PNG 分区尺寸无效');
          const blob=await new Promise<Blob|null>(resolve=>output!.toBlob(resolve,'image/png'));
          check();
          if(!blob)throw new Error('PNG 分区编码失败');
          return blob;
        } catch(error) {
          cached=undefined;
          throw error;
        } finally {
          if(output && output!==canvas)output.width=output.height=0;
        }
      },
      destroy(){
        if(disposed)return;
        disposed=true;cached=undefined;layers.length=0;
        graph?.destroy();graph=undefined;canvas.width=canvas.height=0;host.remove();
      }
    };
  } catch(error) {graph?.destroy();host.remove();throw error;}
}
