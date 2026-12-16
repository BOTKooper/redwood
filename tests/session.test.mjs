import test from "node:test";
import assert from "node:assert/strict";
import {installSessions} from "../web/session.js";

class Socket {
    static OPEN = 1;
    sent = [];
    constructor(url) {
        assert.equal(url.searchParams.get("instance"), "test-process");
        Socket.last = this;
    }
    open() { this.readyState = 1; this.onopen(); }
    send(data) { this.sent.push(JSON.parse(data)); }
    receive(Ok) { this.onmessage({data:JSON.stringify({Ok})}); }
    close() { this.readyState = 3; this.onclose?.(); }
}
function setup() {
    globalThis.WebSocket = Socket;
    globalThis.location = new URL("http://localhost:8080/");
    globalThis.window = {};
    installSessions("test-process");
    const results = [];
    const id = window.redwoodOpen(data => results.push(JSON.parse(data)));
    const send = msg => window.redwoodSend(id, JSON.stringify(msg));
    send({Connect:0});
    const socket = Socket.last;
    socket.open();
    socket.receive({Connected:[{}, 0, false, null]});
    results.length = 0;
    return {socket, send, results};
}
test("a resumed tab restores the confirmed database before requesting stats", () => {
    const {socket,send,results} = setup();
    send({Select:[5,true]});
    socket.receive({Selected:[5,null]});
    socket.close();
    send({Run:["Stats",null]});
    const fresh = Socket.last;
    fresh.open();
    assert.deepEqual(fresh.sent,[{Connect:0}]);
    fresh.receive({Connected:[{},0,false,null]});
    assert.deepEqual(fresh.sent,[{Connect:0},{Select:[5,true]}]);
    fresh.receive({Selected:[5,null]});
    assert.deepEqual(fresh.sent[2],{Run:["Stats",null]});
    assert.equal(results.length,1);
});
test("interrupted operations fail once and are never sent again", () => {
    const {socket,send,results} = setup();
    send({Run:[{Console:"INCR x"},null]});
    socket.close();
    assert.equal(results.length,1);
    assert.ok(results[0].Err);
    send({Run:["Stats",null]});
    const fresh = Socket.last;
    fresh.open();
    fresh.receive({Connected:[{},0,false,null]});
    assert.deepEqual(fresh.sent,[{Connect:0},{Run:["Stats",null]}]);
});
test("failed restoration discards queued operations and explicit disconnect clears the profile", () => {
    const {socket,send,results} = setup();
    socket.close();
    send({Run:[{Console:"INCR x"},null]});
    const fresh = Socket.last;
    fresh.open();
    fresh.onmessage({data:'{"Err":"denied"}'});
    assert.deepEqual(fresh.sent,[{Connect:0}]);
    assert.deepEqual(results,[{Err:"denied"}]);
    send("Disconnect");
    send({Connect:1});
    Socket.last.open();
    assert.deepEqual(Socket.last.sent,[{Connect:1}]);
});
test("Stop removes an unsent batch at every stage of reconnect", () => {
    for (const stage of ["opening", "connecting", "selecting"]) {
        const {socket,send,results} = setup();
        send({Select:[5,true]});
        socket.receive({Selected:[5,null]});
        results.length = 0;
        socket.close();
        send({Batch:[["a","b"],"Delete"]});
        const fresh = Socket.last;
        if (stage === "opening") send("Cancel");
        fresh.open();
        if (stage === "connecting") send("Cancel");
        fresh.receive({Connected:[{},0,false,null]});
        if (stage === "selecting") send("Cancel");
        fresh.receive({Selected:[5,null]});
        assert.deepEqual(fresh.sent,[{Connect:0},{Select:[5,true]}]);
        assert.equal(results.length,1);
        assert.deepEqual(results[0].Ok.Batch,{
            action:"Delete", total:2, done:[], error:"Stopped before sending.",
        });
        fresh.close();
        assert.equal(results.length,1);
    }
});
test("Stop forwards cancellation for a dispatched batch without expecting another reply", () => {
    const {socket,send,results} = setup();
    const batch = {Batch:[["a"],{Expire:60}]};
    send(batch);
    send("Cancel");
    assert.deepEqual(socket.sent,[{Connect:0},batch,"Cancel"]);
    socket.receive({Batch:{action:{Expire:60},total:1,done:[],error:"Stopped."}});
    socket.close();
    assert.equal(results.length,1);
});
