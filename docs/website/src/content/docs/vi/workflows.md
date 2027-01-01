---
title: "Quy trình"
description: "Soạn một quy trình Python, mô phỏng một kịch bản, đặt mặc định khi chạy và bắt đầu, kiểm tra và quản lý các lần chạy thật."
---

Mở **Quy trình** từ menu **Thao tác khác → Quy trình** của thanh bên hoặc từ thanh điều hướng trên thiết bị di động. Để thêm Quy trình vào thanh điều hướng trên thiết bị di động, hãy bật nó trong **Cài đặt > Ứng dụng > Giao diện > Thanh điều hướng trên thiết bị di động**. Một quy trình điều phối cuộc trò chuyện, lệnh Shell và quyết định của con người. Hãy sửa mã nguồn Python để thay đổi các bước. Dùng đồ thị để kiểm tra một lần chạy.

Hộp thoại Quy trình có thể phóng to và liệt kê các quy trình đã lưu. **Tạo mới** mở một bản nháp khởi đầu trong trình soạn thảo. **Nhập** lưu một bản sao của tệp quy trình trong mục Quy trình, và tệp gốc vẫn giữ nguyên. Một quy trình chạy từ bản sao đã lưu của nó.

Mục **Bản nháp** liệt kê các bản nháp được giữ trong trình duyệt này. Mở một bản nháp để tiếp tục chỉnh sửa, hoặc nhân bản hay xóa nó.

Mỗi quy trình đã lưu hiển thị tên của nó, liên kết **Lịch sử**, **Xem các lần chạy**, và các nút **Sửa** và **Chạy**. Menu của nó chứa **Nhân bản**, **Mặc định khi chạy** và **Xóa quy trình**. **Nhân bản** sao chép mã nguồn và mặc định khi chạy, trong khi lịch chạy và lịch sử lần chạy vẫn ở với bản gốc. **Xóa quy trình** gỡ quy trình đã lưu và giữ lại các lần chạy hiện có.

Trước khi xóa một quy trình, hãy tạm dừng các lịch chạy của nó trong **Prompt theo lịch**, kể cả những lịch dùng bản sửa đổi cũ hơn. Lịch chạy đã tạm dừng không thể tiếp tục sau khi xóa.

## Thử một mô phỏng {#try-a-simulation}

Dùng [Garcon Script](/vi/garcon-script/) để điều phối công việc trong một cuộc trò chuyện. Dùng quy trình để lặp lại cùng các bước và thử các quyết định khác nhau trước khi bắt đầu một lần chạy thật.

Chọn **Tạo mới**. Trình soạn thảo mở một bản khởi đầu Python với chương trình này.

```python
async def run(wf, inputs):
    draft = await wf.start_chat_blocking(
        "Draft a release note.", name="write", data={"topic": inputs["topic"]},
    )
    while True:
        verdict = await wf.ask(
            "Approve the note or request edits.\n" + draft["text"],
            name="review",
            choices=[{"id": "approved"}, {"id": "changes_requested", "fields": {"feedback": "text"}}],
        )
        if verdict["choice"] == "approved":
            return draft
        draft = await wf.fork(
            draft["checkpoint"], "Revise the draft.", name="fix", data={"feedback": verdict["feedback"]},
        )

workflow(name="Review a release note", inputs={"topic": "text"}, run=run)
```

Mỗi lời gọi được chờ là một bước. `wf.ask` chờ một người, và `wf.fork` bắt đầu một cuộc trò chuyện mới từ điểm kiểm tra của một câu trả lời trước đó.

Dùng **Chèn đoạn mẫu Python** để thêm mã tại vị trí con trỏ. Bạn có thể hoàn tác thao tác chèn này chỉ trong một bước.

1. Mở tab **Mô phỏng**. Trong **Phản hồi**, chọn **Phê duyệt ngay** và chọn **Mô phỏng**. Bên viết tạo bản nháp A. Bên đánh giá phê duyệt nó và quy trình trả về A.
2. Trong cùng bản nháp, chọn **Yêu cầu sửa hai lần** và mô phỏng lại. Yêu cầu đầu tiên fork điểm kiểm tra của bản nháp A kèm phản hồi để tạo B. Yêu cầu thứ hai fork điểm kiểm tra của B để tạo C. Lần đánh giá thứ ba phê duyệt C.
3. Chọn **Xem thay đổi đầu tiên** và mở rộng **So sánh đầu vào và kết quả**. Tìm lần đánh giá đầu tiên mà quyết định đã thay đổi. Trong một lần chạy thật, một người cung cấp quyết định đó và mọi phản hồi được yêu cầu.

Tab **Mô phỏng** hiển thị đồ thị cạnh các điều khiển kịch bản. Kéo vách ngăn hoặc dùng phím mũi tên để đổi kích thước chúng. Trên điện thoại, đồ thị và các điều khiển xếp chồng. Mô phỏng dùng phản hồi tổng hợp và không cần tác nhân hay thực thi thật. Nó hoạt động trên các chỉnh sửa chưa lưu. Đầu vào `model` hoặc `project` dùng cùng bộ chọn như hộp thoại Chạy. Với đầu vào `model`, một trường có thể thu gọn riêng chứa JSON giả cho mô phỏng, kể cả khi bạn ngoại tuyến.

## Lưu bản sửa đổi {#save-revisions}

**Lưu** lưu một bản sửa đổi bất biến trong không gian làm việc trên bộ điều khiển. Khi có chỉnh sửa chưa lưu, **Chạy** trở thành **Lưu và chạy**, tức lưu một bản sửa đổi mới trước. Lần chạy sau đó nêu rõ bản sửa đổi nó dùng. **Lịch sử** liệt kê các bản sửa đổi trước đó. Chọn một bản để so sánh mã nguồn bằng **So sánh các bản lưu**, chạy bản sửa đổi đó, hoặc khôi phục mã nguồn của nó vào một bản nháp.

Bản nháp và kịch bản ở lại trong trình duyệt này và bị xóa khi đăng xuất hoặc khi thay đổi tài khoản đã được xác nhận. Bản sửa đổi và lần chạy đã lưu vẫn ở trên bộ điều khiển.

## Mặc định khi chạy {#run-defaults}

**Mặc định khi chạy** được lưu cùng quy trình và áp dụng cho mọi bước để ngỏ một lựa chọn. Mở chúng từ thanh công cụ của trình soạn thảo hoặc từ menu của một quy trình đã lưu. Thay đổi mặc định của một quy trình đã lưu sẽ lưu một bản sửa đổi mới, vì chúng là một phần của mã nguồn đã lưu.

| Cài đặt | Tác dụng |
| --- | --- |
| Tác nhân và mô hình | Tác nhân, nhà cung cấp, endpoint, mô hình và chế độ suy luận mặc định cho các bước hội thoại không có mô hình riêng |
| Đường dẫn dự án | Trình thực thi và thư mục mặc định cho các bước không có dự án riêng |
| Đầu vào | Giá trị đã lưu điền sẵn vào từng đầu vào khi bạn bắt đầu một lần chạy |
| Quyền của nhà cung cấp | Chế độ quyền nhà cung cấp cho các bước không có chế độ riêng |
| Hạn chế Garcon Script | **Dùng quy tắc của trình thực thi**, **Chỉ đọc** hoặc **Tắt** cho các tác nhân mà quy trình khởi động |
| Đặt lại mặc định | Xóa mọi mặc định |

Một bước dùng đối số riêng của nó trước, rồi đến lựa chọn bạn đưa ra trong **Mặc định khi chạy** ở hộp thoại Chạy, rồi đến mặc định khi chạy đã lưu. Một bước không có mục nào trong số này sẽ dùng mặc định của trình thực thi và tác nhân. Một bước Shell bỏ qua mặc định mô hình. Lựa chọn bạn đưa ra trong hộp thoại Chạy được lưu cùng lần chạy và dùng lại khi phát lại và trong lịch chạy. Bắt đầu một lần chạy không bao giờ thay đổi quy trình đã lưu hay quyền của nó. Hạn chế Script chỉ có thể thu hẹp [quy tắc của trình thực thi](/vi/permissions/#script-rules), vốn vẫn là giới hạn trên.

## Chọn mô hình và dự án {#choose-models-and-projects}

Khai báo đầu vào `model` để cho phép một người chọn tác nhân và mô hình cho một loại bước, và đầu vào `project` để chọn nơi một bước chạy. Truyền cả hai cho từng bước. Nhiều bước có thể dùng chung một đầu vào.

```python
async def run(wf, inputs):
    result = await wf.start_chat_blocking(
        "Review the changes.", name="review", model=inputs["reviewer"], project=inputs["project"],
        data={"task": inputs["task"]},
    )
    return await wf.start_chat_blocking(
        "Apply the review.", name="write", model=inputs["reviewer"], project=inputs["project"],
        data={"review": result["text"]},
    )

workflow(
    name="Revise",
    inputs={"task": "text", "project": "project", "reviewer": "model"},
    run=run,
)
```

Mỗi bộ chọn `model` dùng danh mục của trình thực thi bạn chọn cho nó. Mỗi bộ chọn `project` có một trình thực thi và một đường dẫn, cùng các ghim và trình duyệt thư mục như Cuộc trò chuyện mới. Một mô hình và một dự án phải ở cùng trình thực thi, và Garcon từ chối một bước trộn hai trình thực thi. Dùng `{"type": "project", "allow_new": True}` cho một thư mục đích chưa tồn tại. Garcon không bao giờ tự ý thay mô hình khác. Một lựa chọn bị thiếu, hoặc không khả dụng trên trình thực thi của nó, sẽ chặn việc bắt đầu và nêu rõ vấn đề.

Dùng đầu vào khởi chạy cho những giá trị bạn biết trước lần chạy, như văn bản tác vụ và một mô hình. Dùng `wf.ask` cho những giá trị bạn biết trong lúc chạy. Một câu hỏi có thể hỏi về mô hình hoặc dự án cũng như văn bản. Một quy trình có thể không khai báo đầu vào nào và hỏi câu hỏi đầu tiên bằng `wf.ask`.

Hạn mức và phương án dự phòng thuộc về quy trình. Kết quả bước đã ghi hoặc đầu vào khởi chạy có thể cho Python biết nên dùng mô hình nào. Garcon không kiểm tra hạn mức và không tự động thử lại một bước thất bại hay chưa chắc chắn. [Hướng dẫn công cụ quy trình](https://github.com/cfal/garcon/blob/main/docs/workflow-engine.md) có phần hướng dẫn đầy đủ.

## Các bước, biên nhận và kết quả {#steps-receipts-and-results}

Một bước là một lời gọi được chờ. `wf.start_chat_blocking` bắt đầu một cuộc trò chuyện và trả về câu trả lời của nó, với `text` và một `checkpoint` bạn có thể truyền cho `wf.fork`. `wf.run_shell_blocking` chạy nguyên văn một lệnh trên trình thực thi của dự án và trả về `exit_code`, `output` và `complete` của nó. Garcon giữ 64 KiB cuối cùng mà một lệnh in ra. Nếu đầu ra tiêu chuẩn vượt quá 192 KiB khi ở dạng chuỗi JSON, Garcon giữ hậu tố dài nhất vừa khít. Cả hai giới hạn đều đặt `complete` thành `False`, nên hãy kiểm tra nó trước khi dựa vào toàn bộ đầu ra. Cả hai đều chấp nhận `data=` cho đầu vào của prompt hoặc lệnh.

`wf.start_chat` và `wf.run_shell` trả về biên nhận ngay khi lượt được tiếp nhận, nên bạn có thể bắt đầu nhiều lượt và thu các phản hồi theo thứ tự bằng `wf.get_turn(receipt)`. `wf.resume_chat` thêm một lượt vào một cuộc trò chuyện hiện có. Với `allow_steer=True`, nó có thể định hướng một lượt đang chạy.

Một lượt thất bại hoặc bị gián đoạn sẽ tạm dừng lần chạy ở **Cần xử lý** theo mặc định, hoặc trả về Python khi `check=False` để Python xử lý. Chỉ lỗi có thể thử lại mới cung cấp **Thử lại**, tức bắt đầu một lần thử mới. Garcon không bao giờ tự động gửi lại prompt.

## Bắt đầu công việc thật {#start-real-work}

Chọn **Chạy** trên một quy trình đã lưu để xem lại đầu vào và bắt đầu nó ngay. Lịch chạy là tùy chọn.

1. Hộp thoại Chạy hiển thị bản sửa đổi và một điều khiển cho mỗi đầu vào. Đầu vào văn bản nhận nhiều dòng. Đầu vào `model` dùng bộ chọn mô hình từ Cài đặt. Đầu vào `project` dùng bộ chọn trình thực thi và **Đường dẫn dự án** từ Cuộc trò chuyện mới, với các đường dẫn đã ghim của trình thực thi đó ở bên dưới và các thao tác duyệt hoặc ghim.
2. Nếu một số bước kế thừa mô hình của chúng, hãy mở **Mặc định khi chạy** cho **Mô hình mặc định cho lần chạy này**. Đó là cùng bộ chọn mô hình như trong Cài đặt. Nó bắt đầu với mặc định khi chạy đã lưu của bạn và áp dụng cho các bước hội thoại không có mô hình riêng. Chọn tác nhân hoặc mô hình khác ở đó sẽ ghi đè mặc định chỉ cho lần chạy này, và chọn **Xóa** để bỏ lựa chọn riêng và dùng lại cài đặt mặc định đã lưu. Quy trình đã lưu của bạn không thay đổi, và quyền của nó cũng vậy.
3. Điền các đầu vào. Một ghi chú giải thích rằng các bước sau có thể dùng lại những lựa chọn này trong lần chạy này. Sau đó xem lại **Các bước**. Nó liệt kê mọi lời gọi trong mã nguồn, kể cả lời gọi mà lần chạy này có thể bỏ qua. Mỗi bước hiển thị prompt hoặc lệnh, tác nhân và chế độ quyền của nó. Mở một bước để xem trình thực thi, thư mục, mô hình, nhà cung cấp và hạn chế Script đã được phân giải của nó. Một mô hình hoặc dự án mà quy trình chọn sau được hiển thị là **Chọn sau**.
4. Khi có nhiều trình thực thi được cấu hình, hãy chọn một trình thực thi cho trường dự án để xem các đường dẫn đã ghim của nó. Mở **Mặc định khi chạy** và đặt **Hạn mức khởi chạy** cho giới hạn khởi chạy tùy chọn. Hạn mức trống nghĩa là không giới hạn.
5. Chọn **Chạy**. Khi một bước bỏ qua kiểm tra quyền, nút ghi **Chạy và bỏ qua kiểm tra quyền** và một thông báo giải thích rằng các tác nhân đó có thể dùng công cụ của nhà cung cấp mà không hỏi. Quy tắc Script vẫn áp dụng.

Một tác nhân của quy trình thủ công có thể tạm dừng ở quy tắc Hỏi. Hãy trả lời nó trong cuộc trò chuyện của tác nhân đó. Các câu hỏi của quy trình xuất hiện trong lần chạy. Một lần chạy theo lịch không bao giờ chạy ở chế độ bỏ qua kiểm tra quyền và không bao giờ tự phê duyệt yêu cầu của quy tắc “Hỏi”.

**Chạy và bỏ qua kiểm tra quyền** áp dụng cho công việc trong bản xem trước cho lần chạy này. Các bước sau khởi động, tiếp tục hoặc định hướng chính các cuộc trò chuyện của lần chạy trong phạm vi đó không cần bạn xác nhận lại. Nếu câu trả lời cho một câu hỏi sau đó yêu cầu bỏ qua kiểm tra quyền, câu hỏi hiển thị các cài đặt và đích bị ảnh hưởng và cung cấp **Gửi và bỏ qua kiểm tra quyền**.

Nếu một cài đặt, thư mục hoặc lựa chọn mô hình trong bản xem trước thay đổi sau khi xem trước, Garcon từ chối bắt đầu và không tạo lần chạy nào. Hộp thoại hiển thị bản xem trước mới kèm thông báo. Khi đó việc bắt đầu cần thêm một lần nhấn **Chạy**, hoặc **Chạy và bỏ qua kiểm tra quyền** nếu bản xem trước mới cần bỏ qua kiểm tra quyền. Bản xem trước mới không bao giờ tự khởi động lần chạy.

Khi một lần chạy đã bắt đầu, bản sửa đổi đã lưu, đầu vào khởi chạy, đích đến và cài đặt đã phê duyệt của nó giữ cố định. Lưu một bản sửa đổi mới hoặc thay đổi **Mặc định khi chạy** không bao giờ thay đổi một lần chạy đã bắt đầu. Quy tắc hiện hành của trình thực thi vẫn áp dụng ở mọi bước, và một bước có thư mục hoặc mô hình không còn khớp với lần chạy sẽ bị từ chối thay vì bị di chuyển. **Tăng hạn mức** chỉ có thể nâng giới hạn khởi chạy và không bao giờ thay đổi mô hình, thư mục hay quyền. Nếu câu trả lời yêu cầu bỏ qua kiểm tra quyền, hãy chọn **Gửi và bỏ qua kiểm tra quyền** một lần cho phạm vi đó.

Nếu mất phản hồi khởi chạy, hãy kiểm tra thanh bên trước khi bắt đầu lần chạy khác. Mở lại cùng bản sửa đổi với cùng đầu vào và chọn **Thử bắt đầu lại** để lấy lại lần chạy đã bắt đầu. Xem [hướng dẫn công cụ quy trình](https://github.com/cfal/garcon/blob/main/docs/workflow-engine.md) để biết cách soạn và khôi phục.

## Theo dõi pull request {#watching-for-pull-requests}

Garcon không khởi động quy trình nào từ một sự kiện pull request. [Chế độ xem pull request](/vi/pull-requests/) đảm nhiệm việc duyệt. Để đánh giá từng pull request mới, hãy soạn các bước quy trình thông thường.

- Bắt đầu một cuộc trò chuyện trên một trình thực thi đã đăng nhập GitHub, chẳng hạn một trình thực thi có shell và `gh`. Hãy nhắc nó chờ, kiểm tra lại và kết thúc khi tìm thấy một pull request mới.
- Để báo cáo nhiều phát hiện, hãy cấp cho bước đó một tín hiệu bằng `signal=` và `schema=`, và nhắc tác nhân đặt một lời gọi `emit_signal` cho mỗi pull request, tối đa 64 mục, vào một khối ở cuối phản hồi của nó không có lời gọi công cụ nào sau đó. `wf.each_signal` khởi động một hàm gọi lại cho mỗi mục được báo cáo sau khi Garcon đánh giá khối đó, chẳng hạn một bước đánh giá, thay vì trong lúc tác nhân tiếp tục giữa các lời gọi công cụ. Để có kết quả tăng dần theo thời gian, hãy dùng các bước phát tín hiệu riêng. Một câu hỏi với `choices=` có thể kiểm soát điều gì xảy ra tiếp theo.
- `wf.sleep_until` tạm dừng lần chạy cho đến một hạn chót. Một bước Shell như `wf.run_shell_blocking("gh pr list", project=project)` là một cách tùy chọn để chạy kiểm tra, và mỗi lần thăm dò là một bước và một bộ hẹn giờ.

## Các lần chạy trong thanh bên {#runs-in-the-sidebar}

Các lần chạy xuất hiện trong cùng danh sách thanh bên với cuộc trò chuyện, kèm trạng thái và nguồn gốc của chúng. Khi bật lồng nhau, một lần chạy được một cuộc trò chuyện khởi động nằm dưới cuộc trò chuyện đó và không thể chuyển sang cuộc trò chuyện khác. Khi bạn dừng cuộc trò chuyện, lần chạy vẫn tiếp tục. Xóa cuộc trò chuyện chuyển lần chạy lên cấp cao nhất. Thanh bên tải cuộc trò chuyện và lần chạy cùng nhau và hiển thị một trạng thái đang tải. Một lần chạy được nhóm dưới trình thực thi chính và dự án của nó, và các cuộc trò chuyện nó tạo ra nằm dưới nó với thụt lề thông thường. Mở rộng một lần chạy để mở các cuộc trò chuyện được hiển thị dưới nó. Một cuộc trò chuyện mà lần chạy chỉ tiếp tục hoặc định hướng vẫn giữ nguyên cuộc trò chuyện mẹ. Mỗi cuộc trò chuyện xuất hiện một lần, và việc nhóm không cấp thêm quyền cuộc trò chuyện nào.

Khi cuộc trò chuyện được lồng nhau, các cuộc trò chuyện con của quy trình tuân theo lựa chọn **Hiện cuộc trò chuyện được ủy quyền đang rảnh** của thanh bên, mặc định là **Chỉ lỗi chưa đọc**. Cuộc trò chuyện đang xử lý và được chọn luôn vượt qua bộ lọc. Nếu lần chạy bị thu gọn, hãy mở rộng nó để xem chúng. Tìm kiếm cũng hiển thị các kết quả khớp bị ẩn. Chế độ phẳng giữ mọi cuộc trò chuyện trong danh sách. Việc ẩn hay hiện một cuộc trò chuyện con không bao giờ thay đổi những cuộc trò chuyện mà một lần chạy sở hữu để xóa.

Bạn có thể đổi tên bất kỳ lần chạy nào, đang hoạt động hay đã lưu trữ, từ **Đổi tên** trong menu dòng của nó hoặc bằng phím tắt đổi tên cuộc trò chuyện (`Ctrl+R` theo mặc định) khi lần chạy được chọn. Đổi tên chỉ thay đổi tên hiển thị của lần chạy. Nó cập nhật những gì tìm kiếm theo tên và tiêu đề tìm thấy, không bao giờ thay đổi vị trí của nó trong danh sách, và không bao giờ thay đổi tên của quy trình đã lưu hay bất kỳ lần chạy hoặc cuộc trò chuyện nào khác. **Xem các lần chạy** và `workflow:id:<id>` vẫn tìm thấy lần chạy thông qua quy trình đã lưu của nó.

Một cửa sổ hiển thị một cuộc trò chuyện hoặc một lần chạy tại một thời điểm. Chọn một lần chạy hoặc một cuộc trò chuyện được sở hữu trong thanh bên sẽ dùng lại cửa sổ hiện tại và đưa tiêu điểm tới một đích đã mở, ngay cả khi **Hoán đổi các cuộc trò chuyện đang mở khi kéo hoặc chọn cuộc trò chuyện được ủy quyền** đang bật. Nút khay Quy trình trên một cuộc trò chuyện được sở hữu thì tuân theo cài đặt cuộc trò chuyện được ủy quyền đó. Trên máy tính để bàn, nó hoán đổi khi cài đặt đó bật, và khi tắt, nó đưa tiêu điểm tới một lần chạy đã được đặt hoặc thay thế cuộc trò chuyện hiện tại. Trên thiết bị di động, nút khay hiển thị quy trình thay cho cuộc trò chuyện đang nhìn thấy và dùng lại chế độ xem lần chạy hiện có.

Trên máy tính để bàn, kéo một lần chạy từ thanh bên vào giữa một cửa sổ để thay thế cuộc trò chuyện hoặc lần chạy của nó, hoặc vào một cạnh để mở chế độ chia đôi. Nếu lần chạy đã mở, Garcon đưa tiêu điểm tới nó. Khi bật **Hoán đổi các cuộc trò chuyện đang mở khi kéo hoặc chọn cuộc trò chuyện được ủy quyền**, thả nó lên một cuộc trò chuyện hoặc lần chạy đang hiển thị khác sẽ hoán đổi hai bên.

Mở một lần chạy từ [tìm kiếm](/vi/search/#open-a-chat-or-run-from-search), hoặc thu hẹp danh sách bằng `workflow:` cho mọi lần chạy, `workflow:release` cho các lần chạy có tên hiển thị chứa văn bản đó hoặc có ID định nghĩa khớp, `workflow:"Release notes"` cho các lần chạy có đúng tên hiển thị đó, hoặc `workflow:id:<id>` cho danh tính quy trình đã lưu của nó qua các lần đổi tên. Thêm `is:archived` để gồm cả các lần chạy đã lưu trữ. **Xem các lần chạy** áp dụng bộ lọc danh tính, và việc mở một lần chạy giữ nguyên bộ lọc đó. Xóa tìm kiếm để khôi phục danh sách kết hợp.

Chọn một lần chạy để mở nó trong khung chính. Phần đầu hiển thị trạng thái, bản sửa đổi và nguồn gốc của nó. **Dừng** chỉ xuất hiện trong chế độ xem chính của lần chạy này khi lần chạy đang hoạt động, và nó chặn công việc mới và yêu cầu hủy các lượt đang hoạt động mà lần chạy sở hữu. **Dấu vết** hiển thị đồ thị và **Mã nguồn đã ghim** hiển thị chính xác mã nguồn mà lần chạy đã dùng. Chọn một bước để xem đầu vào, kết quả và mã nguồn của nó, rồi mở cuộc trò chuyện của nó. **Thử lại** chỉ xuất hiện cho các lần thử thất bại có thể thử lại trên một lần chạy đang hoạt động và bắt đầu một lần thử mới với cài đặt khởi chạy ban đầu. Một bước mà Python đã nhận được lỗi của nó không có **Thử lại**. Một lần thử có kết quả chưa chắc chắn không bao giờ cung cấp **Thử lại** hay gửi lại. Hãy kiểm tra cuộc trò chuyện hoặc trình thực thi của nó trước, rồi dùng **Bỏ lần chạy** ở nơi có cung cấp để kết thúc lần chạy và giữ lại bằng chứng của nó. Một câu hỏi đang chờ hiển thị các trường của nó, hoặc các lựa chọn cho một quyết định. Một lần chạy đã kết thúc hiển thị kết quả của nó. Chỉ các lần chạy của quy trình đã lưu mới cung cấp **Chạy lại**.

**Chi tiết** trong menu dòng của một lần chạy hiển thị trạng thái và nguồn gốc, trình thực thi và dự án của nó, cùng các nút sao chép cho ID lần chạy và cho ID quy trình đã lưu của nó khi có.

Trên máy tính để bàn, nhấp chuột phải vào một dòng lần chạy hoặc mở menu dấu ba chấm của nó để mở cùng menu đó. Trên thiết bị di động, hãy mở nút menu của dòng. Ngoài các thao tác mở rộng nhánh và di chuyển khi được cung cấp, menu có **Ghim** hoặc **Bỏ ghim** trên các lần chạy chưa lưu trữ, **Lưu trữ** khi khả dụng, **Đổi tên** trên các lần chạy đang hoạt động hoặc đã lưu trữ, **Chi tiết**, và một mục **Xóa** màu đỏ trên các lần chạy đã kết thúc hẳn không có lần thử chưa được giải quyết. Nó không có **Dừng** hay các thao tác chỉ dành cho cuộc trò chuyện như **Chia sẻ** hay **Chọn**. Thay vào đó, hãy dùng **Dừng** trong chế độ xem chính của lần chạy.

Không thể lưu trữ một lần chạy đang hoạt động. **Lưu trữ** xuất hiện trên các lần chạy đã kết thúc hẳn nhưng chưa lưu trữ, khi các lần thử đã được nhận cũng đã kết thúc và không còn yêu cầu hủy nào từ thao tác Dừng đang chờ xử lý. Các lần chạy đã hoàn tất, thất bại và đã dừng cũng cần các kết quả chưa chắc chắn của chúng được giải quyết, trong khi một lần chạy bị bỏ có thể giữ bằng chứng lần thử chưa chắc chắn khi được lưu trữ sau khi các lần thử đang chạy của nó kết thúc. Lưu trữ ẩn lần chạy và các cuộc trò chuyện nó sở hữu cùng nhau, và các lần chạy đã lưu trữ vẫn tìm kiếm được với `is:archived`. Mã nguồn, kết quả và lịch sử được giữ lại.

**Xóa** luôn gỡ lần chạy và mọi cuộc trò chuyện nó sở hữu, kể cả các cuộc trò chuyện con được ủy quyền sau đó được chuyển sang dưới các cuộc trò chuyện khác. Xác nhận **Xóa lần chạy** yêu cầu bạn xác nhận bằng **Xóa**. Khi lần chạy sở hữu cuộc trò chuyện, nó liệt kê từng cuộc theo tên và ID dưới **Các cuộc trò chuyện sẽ bị xóa (N)**, và khi nó không sở hữu cuộc nào, nó bỏ qua danh sách và chỉ nói rằng lần chạy bị xóa. Các cuộc trò chuyện mà lần chạy chỉ liên hệ, tiếp tục hoặc định hướng không bao giờ được liệt kê và vẫn giữ nguyên bản ghi hội thoại và cuộc trò chuyện mẹ. Nếu danh sách sở hữu thay đổi trong khi hộp thoại mở, **Xóa** bị tắt cho đến khi bạn hủy và mở lại nó. Nếu việc xóa dừng giữa chừng, lần chạy và các cuộc trò chuyện còn lại nó sở hữu được lưu trữ và không có gì khác bị xóa. Garcon không bao giờ tự hoàn tất việc đó, ngay cả sau khi khởi động lại. Bạn có thể xác nhận lại danh sách còn lại từ một hộp thoại mới mở. Các lần chạy đang hoạt động, lần chạy có lần thử chưa được giải quyết và lần chạy còn yêu cầu hủy từ thao tác Dừng đang chờ xử lý không thể bị xóa.

Các lần chạy đã lưu trữ ở lại cho đến khi bạn xóa chúng. Garcon không bao giờ tự gỡ một lần chạy đã lưu trữ, và thao tác **Xóa** của một lần chạy đã lưu trữ vẫn khả dụng khi nó không còn lần thử chưa được giải quyết nào.
