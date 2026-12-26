[bench.hack.produck.dev/board/flame](https://bench.hack.produck.dev/board/flame)


[5:04 pm, 26/12/2026] Akshat Jain: This is the official benchmark leaderboard for our track. It shows how many tasks each team's search engine has solved, median token consumption, practice attempts and ranking.

Once we implement the three APIs and run the practice benchmark, our results should appear here. We can use it to compare our performance with other teams and optimize both accuracy and token efficiency before the final submission.
[5:06 pm, 26/12/2026] Akshat Jain: How to run our engine on the leaderboard:

1. Run our backend locally on port 8787.
2. Create a submission at https://bench.hack.produck.dev/submit and select Flame → Practice.
3. Copy the generated terminal command and configure it with our backend startup command.
4. Run MODE=check to validate the three APIs.
5. Run MODE=practice to evaluate our engine.
6. Check our score at https://bench.hack.produck.dev/board/flame.

We don't need to deploy our backend. The benchmark runner tests it locally and uploads the results automatically.

We have 20 scored practice attempts and only one final attempt, so we should use them carefully.
